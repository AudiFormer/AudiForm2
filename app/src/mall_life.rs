// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The small lives of the Mall Pastel '95 themes:
//!
//! * **The neon sign** (`neon_life`) hums, and now and then a letter
//!   stutters dark, or dies for a few seconds and buzzes back, as old
//!   signs do. Each letter's glow comes from `mall-neon-letters.png` (made
//!   by `scripts/make-mall-neon.py`); while a letter's level changes the
//!   sign is rebuilt on the CPU (a small picture) with its letters dimmed.
//! * **Confetti** (`confetti`): pastel squiggles, triangles, rings, dot
//!   grids and half moons drifting and turning over the editor's art.
//! * **Fountain light** (`fountain`) on the glazed tiles: bright threads
//!   where three slow waves cross, as light off water plays on a floor, and
//!   a glint or two.
//! * **Live** (`live`): the day theme turns into the night one at dusk and
//!   back at dawn, as the sun sets and rises where the user is, on the
//!   date (`sun.rs`). On the way it passes through the sky's own stages
//!   (`sky_tint`), from the sun 15 degrees up to 12 below: golden hour
//!   (warm gold as the sun gets low), sunset (rosy orange), blue hour
//!   (purple-blue), twilight (deep indigo), then night; mirrored at dawn.
//!   Day turns into night underneath from 6 up to 11 below, so the length
//!   of it all follows the latitude and the season. The pictures
//!   cross-fade (`layers`), the sun sinking and the moon rising.
//!   `AF2_LIVE_ELEVATION=<degrees>` shows the sun at that height (for
//!   previews and screenshots), and `preview` does the same in code.
//!
//! All of it runs on real time, so it moves even where the theme's
//! `motion` is slow, and is turned off with the theme animations.

use std::sync::{Arc, Mutex};

use egui::{
    pos2, vec2, Color32, ColorImage, Painter, Pos2, Rect, Shape, Stroke, TextureHandle,
    TextureOptions, Vec2,
};

use crate::theme::Theme;

// ------------------------------------------------------------ helpers

fn hash(a: u64, b: u64) -> u64 {
    let mut x = a.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ b.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    x ^= x >> 31;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 29;
    x
}

/// 0..1 from two integers.
fn h01(a: u64, b: u64) -> f32 {
    (hash(a, b) >> 40) as f32 / (1u64 << 24) as f32
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

// ------------------------------------------------------------ the clock

/// Minutes since local midnight by the computer's clock.
pub fn local_minutes() -> f32 {
    clock().unwrap_or(12.0 * 60.0)
}

/// The sun's height (degrees) for the Live themes now, at the place: or
/// `AF2_LIVE_ELEVATION`, to preview the sky at a given height.
pub fn live_elevation(user_place: Option<[f64; 2]>) -> f64 {
    if let Some(h) = std::env::var("AF2_LIVE_ELEVATION")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|h| h.is_finite())
    {
        return h.clamp(-90.0, 90.0);
    }
    let local = f64::from(local_minutes());
    let unix = crate::sun::moment(local);
    let offset = crate::sun::utc_offset_minutes(local, crate::sun::now_unix());
    let (lat, lon, _) = crate::sun::place(user_place, offset);
    crate::sun::elevation(lat, lon, unix)
}

#[cfg(windows)]
fn clock() -> Option<f32> {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        weekday: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        ms: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(t: *mut SystemTime);
    }
    let mut t = SystemTime::default();
    // SAFETY: GetLocalTime only fills in the struct it is given.
    unsafe { GetLocalTime(&mut t) };
    Some(f32::from(t.hour) * 60.0 + f32::from(t.minute) + f32::from(t.second) / 60.0)
}

#[cfg(unix)]
fn clock() -> Option<f32> {
    // SAFETY: localtime_r fills in the tm it is given from the time given.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return None;
        }
        Some(tm.tm_hour as f32 * 60.0 + tm.tm_min as f32 + tm.tm_sec as f32 / 60.0)
    }
}

#[cfg(not(any(windows, unix)))]
fn clock() -> Option<f32> {
    None
}

/// Mixes two themes: colours and amounts in between, words and switches
/// from whichever side `m` is nearer.
fn mix_value(a: &serde_json::Value, b: &serde_json::Value, m: f32) -> serde_json::Value {
    use serde_json::Value;
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (fx, fy) = (x.as_f64().unwrap_or(0.0), y.as_f64().unwrap_or(0.0));
            let v = fx + (fy - fx) * f64::from(m);
            if x.is_u64() && y.is_u64() {
                Value::from(v.round().max(0.0) as u64)
            } else if x.is_i64() && y.is_i64() {
                Value::from(v.round() as i64)
            } else {
                Value::from(v)
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            Value::Array(x.iter().zip(y).map(|(p, q)| mix_value(p, q, m)).collect())
        }
        (Value::Object(x), Value::Object(y)) => {
            let mut out = serde_json::Map::new();
            for (k, v) in x {
                out.insert(
                    k.clone(),
                    match y.get(k) {
                        Some(w) => mix_value(v, w, m),
                        None if m < 0.5 => v.clone(),
                        None => continue,
                    },
                );
            }
            for (k, w) in y {
                if !x.contains_key(k) && m >= 0.5 {
                    out.insert(k.clone(), w.clone());
                }
            }
            Value::Object(out)
        }
        _ => {
            if m < 0.5 {
                a.clone()
            } else {
                b.clone()
            }
        }
    }
}

/// `day` turned `m` of the way into `night`, with the sky's colour for
/// the sun's height that gives `m` (see [`blend_at`]). For tests: the app
/// blends by the sun's height since the Mall phases came in.
#[cfg(test)]
pub fn blend(day: &Theme, night: &Theme, m: f32) -> Theme {
    let m = m.clamp(0.0, 1.0);
    let tint = if m > 0.0 && m < 1.0 {
        sky_tint(elevation_for_mix(m))
    } else {
        None
    };
    blend_with(day, night, m, tint)
}

/// The live theme with the sun `h` degrees up (negative below the
/// horizon): day into night as `sun::night_mix` says, tinted by the sky's
/// stage there (`sky_tint`).
pub fn blend_at(day: &Theme, night: &Theme, h: f64) -> Theme {
    blend_with(day, night, crate::sun::night_mix(h), sky_tint(h))
}

/// What the live theme `day` (turning into `night`) looks like with the
/// sun `h` degrees up: for tests.
#[cfg(test)]
pub fn preview(day: &Theme, night: &Theme, h: f64) -> Theme {
    blend_at(day, night, h)
}

/// A spectrum's stops darkest first: a light theme lists its own pale to
/// dark, a dark one dark to bright, and blending the two stop by stop
/// would mix the ends together into grey.
fn dark_first(stops: &mut [[u8; 3]]) {
    if stops.len() >= 2 && rel_lum(stops[0]) > rel_lum(stops[stops.len() - 1]) {
        stops.reverse();
    }
}

fn blend_with(day: &Theme, night: &Theme, m: f32, tint: Option<([u8; 3], f32)>) -> Theme {
    let (mut day_s, mut night_s) = (day.clone(), night.clone());
    dark_first(&mut day_s.spectrum);
    dark_first(&mut night_s.spectrum);
    let (day_ref, night_ref) = (day, night);
    let (day, night) = (&day_s, &night_s);
    let mut out = match (serde_json::to_value(day), serde_json::to_value(night)) {
        (Ok(a), Ok(b)) => {
            serde_json::from_value(mix_value(&a, &b, m)).unwrap_or_else(|_| day.clone())
        }
        _ => day.clone(),
    };
    if m <= 0.0 {
        out.spectrum = day_ref.spectrum.clone();
    } else if m >= 1.0 {
        out.spectrum = night_ref.spectrum.clone();
    }
    if let Some(tint) = tint {
        dusk(&mut out, day, night, tint);
    }
    out.name = day.name.clone();
    out.live = day.live.clone();
    out.live_mix = m;
    out.live_blended = true;
    out
}

/// The sun's height (degrees) at which `sun::night_mix` gives `m`.
#[cfg(test)]
fn elevation_for_mix(m: f32) -> f64 {
    let (mut hi, mut lo) = (20.0f64, -20.0f64);
    for _ in 0..40 {
        let mid = 0.5 * (hi + lo);
        if crate::sun::night_mix(mid) < m {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    0.5 * (hi + lo)
}

/// The sky's stages by the sun's height (degrees): its colour and how
/// strongly it tints the grounds. Golden hour as the sun gets low, sunset
/// round the horizon, blue hour and twilight below it; none in full day
/// (15 up) or full night (12 below). The same at dawn.
const SKY: [(f64, [u8; 3], f32); 8] = [
    (15.0, [255, 196, 104], 0.0),
    // Golden hour: warm gold.
    (8.0, [255, 190, 96], 0.42),
    // The sun low: amber going orange.
    (2.5, [255, 146, 84], 0.42),
    // Sunset: rosy orange.
    (-1.0, [246, 112, 128], 0.46),
    // After it: mauve.
    (-4.0, [184, 100, 172], 0.42),
    // Blue hour: purple-blue.
    (-7.0, [100, 100, 206], 0.42),
    // Twilight: deep indigo going into night.
    (-10.0, [62, 52, 146], 0.26),
    (-12.0, [40, 32, 100], 0.0),
];

/// The sky's colour and strength with the sun `h` degrees up, or None in
/// full day and full night.
pub fn sky_tint(h: f64) -> Option<([u8; 3], f32)> {
    if !h.is_finite() || h >= SKY[0].0 || h <= SKY[SKY.len() - 1].0 {
        return None;
    }
    let i = SKY
        .iter()
        .position(|s| s.0 <= h)
        .unwrap_or(SKY.len() - 1)
        .max(1);
    let (h0, c0, s0) = SKY[i - 1];
    let (h1, c1, s1) = SKY[i];
    let t = ((h0 - h) / (h0 - h1)).clamp(0.0, 1.0) as f32;
    let mut c = [0u8; 3];
    for k in 0..3 {
        c[k] = lerp(f32::from(c0[k]), f32::from(c1[k]), t).round() as u8;
    }
    let strength = lerp(s0, s1, t);
    (strength > 0.0).then_some((c, strength))
}

/// WCAG relative luminance of an sRGB colour.
fn rel_lum(c: [u8; 3]) -> f32 {
    let ch = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
}

/// WCAG contrast ratio of two colours (1..21).
pub fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
    let (x, y) = (rel_lum(a), rel_lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// The least contrast the words keep against the grounds while the live
/// theme blends.
pub const LIVE_MIN_CONTRAST: f32 = 4.5;

/// Between day and night: the grounds take the sky's colour (`tint`)
/// rather than going grey, and the words take whichever side's colours
/// read against them (half-way colours would vanish into the half-way
/// ground); a ground that still reads too close to them is eased away
/// from them, keeping its hue.
fn dusk(out: &mut Theme, day: &Theme, night: &Theme, tint: ([u8; 3], f32)) {
    let (sky, glow) = tint;
    let warm = |c: &mut [u8; 3]| {
        for k in 0..3 {
            c[k] = lerp(f32::from(c[k]), f32::from(sky[k]), glow).round() as u8;
        }
    };
    for c in [
        &mut out.background,
        &mut out.panel,
        &mut out.panel_raised,
        &mut out.wave_background,
        &mut out.grid,
        &mut out.backdrop_top,
        &mut out.backdrop_bottom,
    ] {
        warm(c);
    }
    if let Some(c) = out.backdrop_mid.as_mut() {
        warm(c);
    }
    if let Some(c) = out.meander_bg.as_mut() {
        warm(c);
    }
    // The side whose words read better against the panel.
    let light = contrast(day.text, out.panel) >= contrast(night.text, out.panel);
    let words = if light { day } else { night };
    out.text = words.text;
    out.text_dim = words.text_dim;
    out.title_color = words.title_color;
    out.status_color = words.status_color;
    out.tab_active = words.tab_active;
    out.dark = !light;
    // Lighter under dark words, darker under light ones, until they read.
    let away: [u8; 3] = if light { [255, 255, 255] } else { [0, 0, 0] };
    let text = out.text;
    for c in [
        &mut out.background,
        &mut out.panel,
        &mut out.panel_raised,
        &mut out.wave_background,
    ] {
        let base = *c;
        let mut k = 0.0f32;
        while contrast(text, *c) < LIVE_MIN_CONTRAST && k < 1.0 {
            k = (k + 0.04).min(1.0);
            for i in 0..3 {
                c[i] = lerp(f32::from(base[i]), f32::from(away[i]), k).round() as u8;
            }
        }
    }
    // Dim words, values and links (the accents) and the waveform keep
    // their hue but go darker under dark words (lighter under light ones)
    // until they read against their ground.
    let toward: [u8; 3] = if light { [0, 0, 0] } else { [255, 255, 255] };
    // The waveform keeps one side's own colour (day violet and night mint
    // mixed would be grey), deepened toward a dark violet under dark words.
    let wave_side = if light { day } else { night };
    out.wave_peak = wave_side.wave_peak;
    out.wave_centre = wave_side.wave_centre;
    let wave_toward: [u8; 3] = if light {
        [58, 26, 150]
    } else {
        [255, 255, 255]
    };
    let (panel, raised, wave_bg) = (out.panel, out.panel_raised, out.wave_background);
    for (c, grounds, min) in [
        (&mut out.text_dim, vec![panel, raised], LIVE_DIM_CONTRAST),
        (&mut out.accent, vec![panel, raised], LIVE_ACCENT_CONTRAST),
        (
            &mut out.accent_alt,
            vec![panel, raised],
            LIVE_ACCENT_CONTRAST,
        ),
    ] {
        ease_until(c, &grounds, min, toward);
    }
    for c in [&mut out.wave_peak, &mut out.wave_centre] {
        ease_until(c, &[wave_bg], LIVE_WAVE_CONTRAST, wave_toward);
    }
}

/// The least contrast dim words keep at dusk.
pub const LIVE_DIM_CONTRAST: f32 = 3.5;
/// The least contrast accents (values, links, picked tabs) keep at dusk.
pub const LIVE_ACCENT_CONTRAST: f32 = 3.0;
/// The least contrast the waveform keeps against its ground at dusk.
pub const LIVE_WAVE_CONTRAST: f32 = 3.0;

/// `c` moved toward `toward` (black or white) until it has `min` contrast
/// against every ground, or as far as it goes.
fn ease_until(c: &mut [u8; 3], grounds: &[[u8; 3]], min: f32, toward: [u8; 3]) {
    let base = *c;
    let mut k = 0.0f32;
    while grounds.iter().any(|g| contrast(*c, *g) < min) && k < 1.0 {
        k = (k + 0.03).min(1.0);
        for i in 0..3 {
            c[i] = lerp(f32::from(base[i]), f32::from(toward[i]), k).round() as u8;
        }
    }
}

/// The sun's height (degrees) of the dusk the Live theme lingers at: rose
/// going mauve, just after sunset.
pub const DUSK_ELEVATION: f64 = -2.5;

/// The phases Mall Pastel '95 can be held at (Settings > Appearance >
/// Phase): saved key, name, and the sun's height (degrees) the Live theme
/// shows that look at.
pub const PHASES: [(&str, &str, f64); 9] = [
    ("day", "Day", 20.0),
    ("golden", "Golden Hour", 8.0),
    ("low", "Low Sun", 2.5),
    ("sunset", "Sunset", -1.0),
    ("dusk", "Dusk", DUSK_ELEVATION),
    ("mauve", "Mauve", -4.0),
    ("blue", "Blue Hour", -7.0),
    ("twilight", "Twilight", -10.0),
    ("night", "Night", -15.0),
];

/// The sun's height for a saved phase; None for day (the theme as it is)
/// or an unknown key.
pub fn phase_elevation(key: &str) -> Option<f64> {
    PHASES
        .iter()
        .find(|p| p.0 == key && p.0 != "day")
        .map(|p| p.2)
}

/// The phase's name for a saved key.
pub fn phase_name(key: &str) -> &'static str {
    PHASES.iter().find(|p| p.0 == key).map_or("Day", |p| p.1)
}

/// Whether `name` is the theme a phase applies to (plain Mall Pastel '95,
/// not Live, not Night).
pub fn takes_phase(name: &str) -> bool {
    name == Theme::mall_pastel_95().name
}

/// The sun's height as the Live theme shows it: within 10 degrees of
/// [`DUSK_ELEVATION`] it is drawn toward it, so the rose-and-mauve dusk
/// lasts longer than the sky's other stages; further out it is as it is.
pub fn linger(h: f64) -> f64 {
    const SPAN: f64 = 10.0;
    let d = h - DUSK_ELEVATION;
    if !d.is_finite() || d.abs() >= SPAN {
        return h;
    }
    DUSK_ELEVATION + d * (d.abs() / SPAN).powf(0.6)
}

/// Keeps a live theme blended for the time of day: the theme as chosen
/// (with the user's hues and colours) and what was last made of it.
#[derive(Default)]
pub struct Live {
    chosen: Option<Theme>,
    shown: Option<Theme>,
    step: u32,
    /// The user's coordinates (Settings), if set.
    pub place: Option<[f64; 2]>,
    /// Mall Pastel '95 held at a phase: the sun's height for it.
    pub phase: Option<f64>,
}

impl Live {
    /// Blends `theme` (the app's theme, changed in place) for now, from the
    /// theme as chosen. Anything changed on it since the last blend (a
    /// colour, the grid) is kept. True when it changed.
    pub fn step(&mut self, theme: &mut Theme, themes: &[Theme]) -> bool {
        // Mall Pastel '95 held at a phase (blended, it carries the night's
        // name in `live`, so its pictures cross-fade as the Live theme's do).
        let held = self.phase.filter(|_| takes_phase(&theme.name));
        if held.is_none() && (theme.live.is_empty() || takes_phase(&theme.name)) {
            // A phase just turned off: back to the theme as chosen.
            let back = match (self.chosen.take(), self.shown.take()) {
                (Some(c), Some(s)) if theme.live_blended && c.name == theme.name => {
                    Some(if *theme == s {
                        c.clone()
                    } else {
                        carry(&c, &s, theme)
                    })
                }
                _ => None,
            };
            if let Some(mut c) = back {
                c.live = String::new();
                c.live_blended = false;
                c.live_mix = 0.0;
                *theme = c;
                return true;
            }
            return false;
        }
        // None: still the theme as chosen last time (most frames), kept
        // without copying it.
        let fresh = match (&self.chosen, &self.shown) {
            (Some(c), Some(s)) if theme.live_blended && c.name == theme.name => {
                if theme == s {
                    None
                } else {
                    Some(carry(c, s, theme))
                }
            }
            _ => Some(theme.clone()),
        };
        // The sun's height in twentieths of a degree, held still past the
        // sky's stages (full day, full night).
        let h = held
            .unwrap_or_else(|| linger(live_elevation(self.place)))
            .clamp(-13.0, 16.0);
        let step = ((h + 90.0) * 20.0).round() as u32;
        let same = match &fresh {
            None => true,
            Some(f) => self.chosen.as_ref() == Some(f),
        };
        if same && step == self.step && theme.live_blended {
            return false;
        }
        let Some(chosen) = fresh.or_else(|| self.chosen.clone()) else {
            return false;
        };
        let night_name = if held.is_some() {
            Theme::mall_pastel_95_night().name
        } else {
            chosen.live.clone()
        };
        let Some(night) = themes.iter().find(|t| t.name == night_name) else {
            return false;
        };
        let mut out = blend_at(&chosen, night, step as f64 / 20.0 - 90.0);
        if held.is_some() {
            out.live = night.name.clone();
        }
        *theme = out.clone();
        self.chosen = Some(chosen);
        self.shown = Some(out);
        self.step = step;
        true
    }
}

/// `chosen` with every field `now` has changed from `shown` (the last blend).
fn carry(chosen: &Theme, shown: &Theme, now: &Theme) -> Theme {
    let (
        Ok(serde_json::Value::Object(mut c)),
        Ok(serde_json::Value::Object(s)),
        Ok(serde_json::Value::Object(n)),
    ) = (
        serde_json::to_value(chosen),
        serde_json::to_value(shown),
        serde_json::to_value(now),
    )
    else {
        return chosen.clone();
    };
    for (k, v) in &n {
        if s.get(k) != Some(v) {
            c.insert(k.clone(), v.clone());
        }
    }
    serde_json::from_value(serde_json::Value::Object(c)).unwrap_or_else(|_| chosen.clone())
}

/// The picture `name` as the live theme shows it now: its day and night
/// versions with how much of each (`opaque` pictures keep the day one
/// whole beneath; others fade it out). Not a live theme: just `name`.
pub fn layers(th: &Theme, name: &str, opaque: bool) -> Vec<(String, f32)> {
    let m = th.live_mix;
    if th.live.is_empty() || name.is_empty() {
        return vec![(name.to_string(), 1.0)];
    }
    let day = name.replace("night", "day").replace("moon", "sun");
    let night = name.replace("day", "night").replace("sun", "moon");
    if m <= 0.002 {
        vec![(day, 1.0)]
    } else if m >= 0.998 {
        vec![(night, 1.0)]
    } else {
        vec![(day, if opaque { 1.0 } else { 1.0 - m }), (night, m)]
    }
}

// ------------------------------------------------------------ the neon sign

/// How lit each part of the sign is at `t` seconds: [swooshes, A, u, d,
/// i-f, o, r, m]. `life` 0..1: how often and how deep it stutters.
pub fn letter_levels(t: f64, life: f32) -> [f32; 8] {
    let mut out = [1.0f32; 8];
    if life <= 0.0 {
        return out;
    }
    let life = life.min(1.0);
    let low = lerp(0.55, 0.05, life);
    let slot_len = f64::from(lerp(40.0, 11.0, life));
    // This slot's event, and the one before (a long one may run over).
    let now_slot = (t / slot_len).floor() as i64;
    for slot in [now_slot - 1, now_slot] {
        let s = slot as u64;
        if h01(s, 0) > 0.35 + 0.55 * life {
            continue;
        }
        let start = slot as f64 * slot_len + f64::from(h01(s, 1)) * slot_len * 0.5;
        let dt = (t - start) as f32;
        if dt < 0.0 {
            continue;
        }
        let letter = 1 + (h01(s, 3) * 7.0).min(6.0) as usize;
        let r = h01(s, 2);
        // A quick on and off, 14 times a second.
        let stutter = |dt: f32| {
            if h01(s ^ 0xABCD, (dt * 14.0) as u64) < 0.5 {
                low
            } else {
                1.0
            }
        };
        if r < 0.07 * life {
            // The whole sign stutters.
            if dt < 0.7 {
                let v = stutter(dt);
                out.iter_mut().for_each(|x| *x = x.min(v));
            }
        } else if r < 0.07 * life + 0.35 * life {
            // A letter dies a while, then buzzes back.
            let dead = 1.5 + 3.0 * h01(s, 4);
            let v = if dt < 0.4 {
                stutter(dt)
            } else if dt < 0.4 + dead {
                low
            } else if dt < 0.75 + dead {
                stutter(dt)
            } else {
                1.0
            };
            out[letter] = out[letter].min(v);
        } else {
            let len = 0.3 + 0.35 * h01(s, 5);
            if dt < len {
                out[letter] = out[letter].min(stutter(dt));
            }
        }
    }
    out
}

/// The hum: a slow breath and a faint buzz (multiplies the whole sign).
pub fn hum(t: f64, life: f32) -> f32 {
    let t = t as f32;
    let breath = 0.5 + 0.5 * (t * 1.7).sin() * (t * 0.43).cos();
    let buzz = h01(0x5151, (t * 30.0) as u64);
    1.0 - (0.04 + 0.06 * life) * breath - 0.035 * life * buzz
}

struct Sign {
    size: [usize; 2],
    rgba: Vec<u8>,
    /// `rgba` premultiplied, as egui keeps it.
    base: Vec<Color32>,
    /// Per pixel, how much each part's glow it holds (feathered).
    weight: Vec<[u8; 8]>,
    tex: TextureHandle,
    shown: [f32; 8],
}

type SignCell = Arc<Mutex<Option<Sign>>>;

fn feathered(map: &[u8], w: usize, h: usize) -> Vec<[u8; 8]> {
    // One channel per part, box-blurred a few pixels each way, so a dark
    // letter's glow fades into its lit neighbour's.
    const R: isize = 14;
    let mut ch = vec![[0f32; 8]; w * h];
    for (i, &g) in map.iter().enumerate() {
        ch[i][(g as usize).min(7)] = 1.0;
    }
    let pass = |src: &Vec<[f32; 8]>, horiz: bool| {
        let mut out = vec![[0f32; 8]; w * h];
        for y in 0..h as isize {
            for x in 0..w as isize {
                let mut acc = [0f32; 8];
                let mut n = 0.0;
                for d in -R..=R {
                    let (xx, yy) = if horiz { (x + d, y) } else { (x, y + d) };
                    if xx < 0 || yy < 0 || xx >= w as isize || yy >= h as isize {
                        continue;
                    }
                    let s = &src[yy as usize * w + xx as usize];
                    for k in 0..8 {
                        acc[k] += s[k];
                    }
                    n += 1.0;
                }
                let o = &mut out[y as usize * w + x as usize];
                for k in 0..8 {
                    o[k] = acc[k] / n;
                }
            }
        }
        out
    };
    let ch = pass(&pass(&ch, true), false);
    ch.iter()
        .map(|c| {
            let sum: f32 = c.iter().sum::<f32>().max(1e-6);
            let mut o = [0u8; 8];
            for k in 0..8 {
                o[k] = (c[k] / sum * 255.0).round() as u8;
            }
            o
        })
        .collect()
}

/// The sign with its letters lit as `levels` say. `base` is `rgba` as
/// egui keeps it (premultiplied), made once: only the pixels a dimmed part
/// reaches are worked out again.
fn composite(
    size: [usize; 2],
    rgba: &[u8],
    base: &[Color32],
    weight: &[[u8; 8]],
    levels: &[f32; 8],
) -> ColorImage {
    let mut pixels = base.to_vec();
    for (i, w) in weight.iter().enumerate() {
        let mut k = 0.0;
        for p in 0..8 {
            k += f32::from(w[p]) / 255.0 * levels[p];
        }
        if k >= 0.999 {
            continue;
        }
        // Unlit, the glow goes but the glass tube stays, dim and dark.
        let px = &rgba[i * 4..i * 4 + 4];
        let a0 = f32::from(px[3]) / 255.0;
        let tube = smooth(0.75, 0.97, a0);
        let shade = 0.28 + 0.72 * k;
        let ch = |c: usize| (f32::from(px[c]) * shade).round() as u8;
        let a = (a0 * (k + (1.0 - k) * tube * 0.85) * 255.0).round() as u8;
        pixels[i] = Color32::from_rgba_unmultiplied(ch(0), ch(1), ch(2), a);
    }
    ColorImage { size, pixels }
}

/// The sign composited as it was before `base` was kept: every pixel
/// converted again each time (the check for [`composite`]).
#[cfg(test)]
fn composite_reference(
    size: [usize; 2],
    rgba: &[u8],
    weight: &[[u8; 8]],
    levels: &[f32; 8],
) -> ColorImage {
    let mut out = rgba.to_vec();
    for (i, w) in weight.iter().enumerate() {
        let mut k = 0.0;
        for p in 0..8 {
            k += f32::from(w[p]) / 255.0 * levels[p];
        }
        if k >= 0.999 {
            continue;
        }
        // Unlit, the glow goes but the glass tube stays, dim and dark.
        let a0 = f32::from(out[i * 4 + 3]) / 255.0;
        let tube = smooth(0.75, 0.97, a0);
        let shade = 0.28 + 0.72 * k;
        for c in 0..3 {
            out[i * 4 + c] = (f32::from(out[i * 4 + c]) * shade).round() as u8;
        }
        out[i * 4 + 3] = (a0 * (k + (1.0 - k) * tube * 0.85) * 255.0).round() as u8;
    }
    ColorImage::from_rgba_unmultiplied(size, &out)
}

/// The neon sign `name` with its letters lit as `levels` say, or None if
/// it has no letter map (then draw the plain sign).
pub fn sign(
    ctx: &egui::Context,
    name: &str,
    bytes: &[u8],
    levels: &[f32; 8],
) -> Option<TextureHandle> {
    let id = egui::Id::new(("af2-neon-life", name));
    let cell: SignCell = ctx.data_mut(|d| d.get_temp_mut_or_default::<SignCell>(id).clone());
    let mut st = cell.lock().ok()?;
    if st.is_none() {
        let img = image::load_from_memory(bytes).ok()?.to_rgba8();
        let map =
            image::load_from_memory(include_bytes!("../../assets/themes/mall-neon-letters.png"))
                .ok()?
                .to_luma8();
        if map.dimensions() != img.dimensions() {
            return None;
        }
        let (w, h) = (img.width() as usize, img.height() as usize);
        let weight = feathered(map.as_raw(), w, h);
        let rgba = img.into_raw();
        let full = [1.0; 8];
        let base = ColorImage::from_rgba_unmultiplied([w, h], &rgba).pixels;
        let first = composite([w, h], &rgba, &base, &weight, &full);
        let tex = ctx.load_texture(format!("neon-life-{name}"), first, opts());
        *st = Some(Sign {
            size: [w, h],
            rgba,
            base,
            weight,
            tex,
            shown: full,
        });
    }
    let s = st.as_mut()?;
    if s.shown != *levels {
        let img = composite(s.size, &s.rgba, &s.base, &s.weight, levels);
        s.tex.set(img, opts());
        s.shown = *levels;
    }
    Some(s.tex.clone())
}

fn opts() -> TextureOptions {
    TextureOptions {
        mipmap_mode: Some(egui::TextureFilter::Linear),
        ..TextureOptions::LINEAR
    }
}

// ------------------------------------------------------------ confetti

/// Pastel shapes drifting over `rect`, `amount` 0..1, at `t` seconds.
pub fn confetti(p: &Painter, rect: Rect, th: &Theme, t: f64, amount: f32) {
    if amount <= 0.0 || th.track_colors.is_empty() || rect.width() < 100.0 {
        return;
    }
    let p = p.with_clip_rect(rect.intersect(p.clip_rect()));
    let t = t as f32;
    let n = (5.0 + 15.0 * amount.min(1.0)).round() as u64;
    let margin = 40.0;
    let (w, h) = (rect.width() + 2.0 * margin, rect.height() + 2.0 * margin);
    let alpha = if th.dark { 0.45 } else { 0.9 } * amount.min(1.0).max(0.4);
    for i in 0..n {
        let r = |k: u64| h01(i + 77, k);
        let size = 9.0 + 15.0 * r(0);
        let rgb =
            th.track_colors[(r(1) * th.track_colors.len() as f32) as usize % th.track_colors.len()];
        let col = Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], (alpha * 255.0) as u8);
        let vx = (r(2) - 0.5) * 16.0;
        let vy = 3.0 + 7.0 * r(3);
        let x = (r(4) * w + vx * t).rem_euclid(w) - margin + rect.left();
        let y = (r(5) * h + vy * t).rem_euclid(h) - margin
            + rect.top()
            + (t * (0.5 + 0.5 * r(6)) + r(7) * 6.3).sin() * 4.0;
        let angle = r(8) * std::f32::consts::TAU + (r(9) - 0.5) * 0.7 * t;
        let (sn, cs) = angle.sin_cos();
        let at = |v: Vec2| pos2(x + v.x * cs - v.y * sn, y + v.x * sn + v.y * cs);
        let line = Stroke::new((size * 0.14).max(1.6), col);
        match i % 5 {
            // A squiggle.
            0 => {
                let pts: Vec<Pos2> = (0..=12)
                    .map(|k| {
                        let u = k as f32 / 12.0;
                        at(vec2(
                            (u - 0.5) * size * 1.8,
                            (u * std::f32::consts::TAU * 1.5).sin() * size * 0.22,
                        ))
                    })
                    .collect();
                p.add(Shape::line(pts, line));
            }
            // A triangle.
            1 => {
                let pts = (0..3)
                    .map(|k| {
                        let a =
                            k as f32 * std::f32::consts::TAU / 3.0 - std::f32::consts::FRAC_PI_2;
                        at(vec2(a.cos(), a.sin()) * size * 0.6)
                    })
                    .collect();
                p.add(Shape::convex_polygon(pts, col, Stroke::NONE));
            }
            // A ring.
            2 => {
                p.circle_stroke(pos2(x, y), size * 0.42, line);
            }
            // A grid of dots.
            3 => {
                for gx in -1..=1 {
                    for gy in -1..=1 {
                        p.circle_filled(
                            at(vec2(gx as f32, gy as f32) * size * 0.32),
                            (size * 0.07).max(1.2),
                            col,
                        );
                    }
                }
            }
            // A half moon.
            _ => {
                let pts = (0..=10)
                    .map(|k| {
                        let a = k as f32 / 10.0 * std::f32::consts::PI;
                        at(vec2(a.cos(), -a.sin()) * size * 0.55)
                    })
                    .collect();
                p.add(Shape::convex_polygon(pts, col, Stroke::NONE));
            }
        }
    }
}

// ------------------------------------------------------------ fountain light

/// How bright the fountain's light is at `(x, y)` points, at `t` seconds:
/// thin bright threads where three slow, bent waves cross zero together.
#[cfg(test)]
pub fn fountain_light(x: f32, y: f32, t: f32) -> f32 {
    let (u, v) = (x * 0.05, y * 0.11);
    let across = (v * 2.3 - t * 0.7).sin();
    let down = (u * 1.3 + t * 0.5).sin();
    fountain_light_with(u, v, t, across, down)
}

/// [`fountain_light`] at `u`, `v` (x and y scaled) with its two inner
/// waves given: `across` (from `v` alone) and `down` (from `u` alone).
#[inline(always)]
fn fountain_light_with(u: f32, v: f32, t: f32, across: f32, down: f32) -> f32 {
    let a = (u * 1.7 + t * 0.9 + across).sin();
    let b = (v * 1.9 - t * 1.1 + down).sin();
    let c = ((u + v) * 1.2 + t * 0.6).sin();
    let q = ((a + b + c) / 3.0).abs();
    (1.0 - q).max(0.0).powi(9)
}

/// Light off water playing over `rect` (the glazed tiles), `amount` 0..1.
pub fn fountain(p: &Painter, rect: Rect, t: f64, amount: f32) {
    if amount <= 0.0 || rect.width() < 2.0 || rect.height() < 2.0 {
        return;
    }
    let ctx = p.ctx();
    let step = 2.0;
    let size = [
        ((rect.width() / step).ceil() as usize).clamp(1, 1600),
        ((rect.height() / step).ceil() as usize).clamp(1, 64),
    ];
    let tf = t as f32;
    let k = amount.min(1.0);
    let mut px = Vec::with_capacity(size[0] * size[1]);
    // `fountain_light` with its inner waves (one along each row, one down
    // each column) worked out once per row and column, not per pixel.
    let cols: Vec<(f32, f32)> = (0..size[0])
        .map(|i| {
            let u = i as f32 * step * 0.05;
            (u, (u * 1.3 + tf * 0.5).sin())
        })
        .collect();
    for j in 0..size[1] {
        let v = j as f32 * step * 0.11;
        let across = (v * 2.3 - tf * 0.7).sin();
        for &(u, down) in &cols {
            let l = fountain_light_with(u, v, tf, across, down) * k;
            // Additive (alpha 0): pale aqua light.
            let c = |x: f32| (x * l * 255.0).min(255.0) as u8;
            px.push(Color32::from_rgba_premultiplied(
                c(0.82),
                c(0.98),
                c(1.0),
                0,
            ));
        }
    }
    let img = ColorImage { size, pixels: px };
    let id = egui::Id::new("af2-fountain");
    let tex = ctx.data_mut(|d| d.get_temp::<TextureHandle>(id));
    let tex = match tex {
        Some(mut tex) if tex.size() == size => {
            tex.set(img, TextureOptions::LINEAR);
            tex
        }
        _ => {
            let tex = ctx.load_texture("fountain", img, TextureOptions::LINEAR);
            ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
            tex
        }
    };
    p.image(
        tex.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    // A glint or two: a small four-point star that swells and fades.
    let slot = (t / 1.6).floor() as u64;
    for g in 0..2u64 {
        let s = hash(slot, g);
        if h01(s, 0) > 0.6 {
            continue;
        }
        let phase = ((t / 1.6).fract() as f32 - h01(s, 1) * 0.4).clamp(0.0, 0.6) / 0.6;
        let e = (phase * std::f32::consts::PI).sin() * k;
        if e <= 0.01 {
            continue;
        }
        let at = pos2(
            rect.left() + h01(s, 2) * rect.width(),
            rect.top() + (0.2 + 0.6 * h01(s, 3)) * rect.height(),
        );
        let r = 2.0 + 4.0 * e;
        let col = Color32::from_rgba_premultiplied(
            (230.0 * e) as u8,
            (250.0 * e) as u8,
            (255.0 * e) as u8,
            0,
        );
        let st = Stroke::new(1.2_f32, col);
        p.line_segment([at - vec2(r, 0.0), at + vec2(r, 0.0)], st);
        p.line_segment([at - vec2(0.0, r), at + vec2(0.0, r)], st);
        p.circle_filled(at, 1.2, col);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keeping the premultiplied sign and redoing only the dimmed pixels
    /// gives exactly the picture redoing every pixel gave.
    #[test]
    fn neon_composite_matches_the_full_rebuild() {
        let img = image::load_from_memory(include_bytes!("../../assets/themes/mall-day-neon.png"))
            .unwrap()
            .to_rgba8();
        let map =
            image::load_from_memory(include_bytes!("../../assets/themes/mall-neon-letters.png"))
                .unwrap()
                .to_luma8();
        let (w, h) = (img.width() as usize, img.height() as usize);
        let weight = feathered(map.as_raw(), w, h);
        let rgba = img.into_raw();
        let base = ColorImage::from_rgba_unmultiplied([w, h], &rgba).pixels;
        let mut sets = vec![[1.0f32; 8], [0.05; 8], [0.55; 8]];
        for k in 0..8 {
            let mut l = [1.0; 8];
            l[k] = 0.05 + 0.1 * k as f32;
            sets.push(l);
        }
        for t in 0..400 {
            sets.push(letter_levels(t as f64 * 0.37, 1.0));
        }
        for l in &sets {
            let a = composite([w, h], &rgba, &base, &weight, l);
            let b = composite_reference([w, h], &rgba, &weight, l);
            assert_eq!(a.size, b.size);
            assert!(a.pixels == b.pixels, "levels {l:?}");
        }
    }

    #[test]
    fn dim_words_accents_and_the_wave_read_all_through_dusk() {
        let day = Theme::mall_pastel_95_live();
        let night = Theme::mall_pastel_95_night();
        let mut h = 15.0;
        while h > -12.5 {
            let t = blend_at(&day, &night, h);
            if sky_tint(h).is_some() {
                for g in [t.panel, t.panel_raised] {
                    assert!(
                        contrast(t.text_dim, g) >= LIVE_DIM_CONTRAST - 0.05,
                        "dim at {h}"
                    );
                    assert!(
                        contrast(t.accent, g) >= LIVE_ACCENT_CONTRAST - 0.05,
                        "accent at {h}"
                    );
                }
                assert!(
                    contrast(t.wave_peak, t.wave_background) >= LIVE_WAVE_CONTRAST - 0.05,
                    "wave at {h}"
                );
            }
            h -= 0.5;
        }
    }

    #[test]
    fn the_live_theme_lingers_at_dusk() {
        assert_eq!(linger(DUSK_ELEVATION), DUSK_ELEVATION);
        assert_eq!(linger(20.0), 20.0);
        assert_eq!(linger(-13.0), -13.0);
        // Rising all the way, with no jump at the edges of the span.
        let mut last = linger(-20.0);
        let mut h = -20.0;
        while h < 20.0 {
            h += 0.05;
            let v = linger(h);
            assert!(v >= last - 1e-9, "{h}");
            assert!((v - last).abs() < 0.2, "jump at {h}");
            last = v;
        }
        // Two degrees past sunset still looks like the dusk's middle.
        assert!((linger(DUSK_ELEVATION + 2.0) - DUSK_ELEVATION).abs() < 1.0);
    }

    #[test]
    fn mall_pastel_holds_a_phase_and_goes_back_to_day() {
        let themes = Theme::builtins();
        let day = Theme::mall_pastel_95();
        let mut th = day.clone();
        let mut live = Live::default();
        // Day: nothing to do.
        assert!(!live.step(&mut th, &themes));
        assert_eq!(th, day);
        live.phase = phase_elevation("dusk");
        assert!(live.step(&mut th, &themes));
        let held = preview(&day, &Theme::mall_pastel_95_night(), DUSK_ELEVATION);
        assert_eq!(th.panel, held.panel);
        assert_eq!(th.name, day.name);
        assert!(!live.step(&mut th, &themes), "held still");
        live.phase = phase_elevation("night");
        assert!(live.step(&mut th, &themes));
        assert_eq!(th.panel, Theme::mall_pastel_95_night().panel);
        live.phase = None;
        assert!(live.step(&mut th, &themes));
        assert_eq!(th.panel, day.panel);
        assert!(!th.live_blended);
        // Every phase reads.
        for (key, _, h) in PHASES {
            let t = blend_at(&day, &Theme::mall_pastel_95_night(), h);
            assert!(
                contrast(t.text, t.panel) >= LIVE_MIN_CONTRAST - 0.01,
                "{key}"
            );
        }
        assert_eq!(phase_elevation("day"), None);
        assert_eq!(phase_name("blue"), "Blue Hour");
    }

    #[test]
    fn the_live_theme_blends_its_colours_and_keeps_its_name() {
        let day = Theme::mall_pastel_95_live();
        let night = Theme::mall_pastel_95_night();
        let half = blend(&day, &night, 0.5);
        assert_eq!(half.name, day.name);
        assert_eq!(half.live, day.live);
        for k in 0..3 {
            let (a, b, m) = (
                day.selection[k] as i32,
                night.selection[k] as i32,
                half.selection[k] as i32,
            );
            assert!((m - (a + b) / 2).abs() <= 1, "{a} {b} {m}");
        }
        // The words read: they are one side's, not half-way.
        assert!(half.text == day.text || half.text == night.text);
        assert_eq!(blend(&day, &night, 0.0).background, day.background);
        assert_eq!(blend(&day, &night, 1.0).background, night.background);
    }

    fn dist(a: [u8; 3], b: [u8; 3]) -> f32 {
        (0..3)
            .map(|k| (f32::from(a[k]) - f32::from(b[k])).powi(2))
            .sum::<f32>()
            .sqrt()
    }

    #[test]
    fn dusk_passes_through_golden_hour_sunset_blue_hour_and_twilight() {
        let day = Theme::mall_pastel_95_live();
        let night = Theme::mall_pastel_95_night();
        let at = |h: f64| preview(&day, &night, h);
        // Full day and full night are the themes as they are.
        assert_eq!(at(30.0).background, day.background);
        assert_eq!(at(16.0).panel, day.panel);
        assert_eq!(at(-30.0).background, night.background);
        assert_eq!(at(-13.0).panel, night.panel);
        let stages = [
            (10.0, "golden hour"),
            (2.0, "sun low"),
            (-3.0, "sunset"),
            (-8.0, "blue hour"),
        ];
        let looks: Vec<Theme> = stages.iter().map(|(h, _)| at(*h)).collect();
        // Each stage clearly differs from the others and from day and night,
        // in the grounds (background and panels).
        let key = |t: &Theme| [t.background, t.panel, t.backdrop_top];
        let far = |a: &Theme, b: &Theme| {
            key(a)
                .iter()
                .zip(key(b).iter())
                .map(|(x, y)| dist(*x, *y))
                .fold(0.0f32, f32::max)
        };
        for (i, (h, name)) in stages.iter().enumerate() {
            assert!(
                far(&looks[i], &day) > 30.0,
                "{name} ({h}) vs day: {}",
                far(&looks[i], &day)
            );
            assert!(
                far(&looks[i], &night) > 30.0,
                "{name} ({h}) vs night: {}",
                far(&looks[i], &night)
            );
            for (j, (h2, name2)) in stages.iter().enumerate().skip(i + 1) {
                let d = far(&looks[i], &looks[j]);
                assert!(d > 30.0, "{name} ({h}) vs {name2} ({h2}): {d}");
            }
        }
        // And they have the sky's colours: warm gold, then orange, rosy at
        // sunset, purple-blue after.
        let bg = |t: &Theme| t.backdrop_top;
        let gold = bg(&looks[0]);
        assert!(gold[0] > gold[2] + 20, "golden hour is warm: {gold:?}");
        let tint = |h: f64| sky_tint(h).unwrap().0;
        assert!(tint(10.0)[1] > tint(2.0)[1], "gold, then more orange");
        let sunset = tint(-1.5);
        assert!(
            sunset[0] > sunset[1] + 80 && sunset[0] > sunset[2] + 60,
            "{sunset:?}"
        );
        let blue = tint(-8.0);
        assert!(blue[2] > blue[0] + 60 && blue[2] > blue[1] + 60, "{blue:?}");
        let blue_hour = bg(&looks[3]);
        assert!(
            blue_hour[2] > blue_hour[0],
            "blue hour is blue: {blue_hour:?}"
        );
        assert!(sky_tint(15.5).is_none() && sky_tint(-12.5).is_none());
    }

    #[test]
    fn the_words_read_all_through_dusk() {
        let day = Theme::mall_pastel_95_live();
        let night = Theme::mall_pastel_95_night();
        let mut h = 20.0;
        while h > -20.0 {
            let t = preview(&day, &night, h);
            for (what, g) in [
                ("panel", t.panel),
                ("background", t.background),
                ("raised", t.panel_raised),
            ] {
                let c = contrast(t.text, g);
                assert!(
                    c >= LIVE_MIN_CONTRAST - 0.01,
                    "at {h}: text on {what} {c:.2}"
                );
            }
            assert!(t.text == day.text || t.text == night.text, "{h}");
            h -= 0.25;
        }
    }

    #[test]
    fn the_blend_by_mix_matches_the_blend_by_height() {
        let day = Theme::mall_pastel_95_live();
        let night = Theme::mall_pastel_95_night();
        for h in [5.0, 0.0, -3.0, -8.0] {
            let m = crate::sun::night_mix(h);
            let a = blend(&day, &night, m);
            let b = blend_at(&day, &night, h);
            assert!(dist(a.background, b.background) <= 2.0, "{h}");
        }
    }

    #[test]
    fn layers_cross_fade_day_and_night_pictures() {
        let mut th = Theme::mall_pastel_95_live();
        th.live_mix = 0.25;
        let l = layers(&th, "mall-day-neon", false);
        assert_eq!(l[0], ("mall-day-neon".to_string(), 0.75));
        assert_eq!(l[1], ("mall-night-neon".to_string(), 0.25));
        assert_eq!(layers(&th, "mall-sun", true)[1].0, "mall-moon");
        let plain = Theme::mall_pastel_95();
        assert_eq!(
            layers(&plain, "mall-day-neon", false),
            vec![("mall-day-neon".to_string(), 1.0)]
        );
    }

    #[test]
    fn a_still_sign_stays_lit_and_a_live_one_stutters_sometimes() {
        assert_eq!(letter_levels(123.0, 0.0), [1.0; 8]);
        let mut dark = 0;
        for i in 0..20_000 {
            let l = letter_levels(i as f64 * 0.05, 1.0);
            if l.iter().any(|&x| x < 0.5) {
                dark += 1;
            }
            assert!(l.iter().all(|&x| (0.0..=1.0).contains(&x)));
        }
        // Some of the time, not most of it.
        assert!(dark > 200 && dark < 8000, "{dark}");
    }

    /// The fountain's rows and columns worked out once give each pixel
    /// exactly the light the formula gives it.
    #[test]
    fn fountain_hoisted_waves_match_the_formula() {
        let step = 2.0f32;
        for t in [0.0f32, 1.3, 77.7, 1234.5] {
            for j in 0..64 {
                let v = j as f32 * step * 0.11;
                let across = (v * 2.3 - t * 0.7).sin();
                for i in 0..1600 {
                    let u = i as f32 * step * 0.05;
                    let down = (u * 1.3 + t * 0.5).sin();
                    let a = fountain_light_with(u, v, t, across, down);
                    let b = fountain_light(i as f32 * step, j as f32 * step, t);
                    assert_eq!(a.to_bits(), b.to_bits(), "{i},{j} at {t}");
                }
            }
        }
    }

    #[test]
    fn fountain_light_is_mostly_dark_with_bright_threads() {
        let mut bright = 0;
        let mut n = 0;
        for x in 0..200 {
            for y in 0..20 {
                let l = fountain_light(x as f32 * 3.0, y as f32, 1.0);
                assert!((0.0..=1.0).contains(&l));
                if l > 0.5 {
                    bright += 1;
                }
                n += 1;
            }
        }
        assert!(bright > 0 && bright * 4 < n, "{bright}/{n}");
    }

    #[test]
    fn a_colour_changed_on_the_blend_is_kept_through_the_next() {
        let day = Theme::mall_pastel_95_live();
        let night = Theme::mall_pastel_95_night();
        let shown = blend(&day, &night, 0.5);
        let mut now = shown.clone();
        now.accent = [1, 2, 3];
        let chosen = carry(&day, &shown, &now);
        assert_eq!(chosen.accent, [1, 2, 3]);
        assert_eq!(chosen.background, day.background);
    }
}
