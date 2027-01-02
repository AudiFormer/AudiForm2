// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Screenshot tests (visual regression), with no GPU: the real window runs
//! headless for a few frames (`App::headless`), what it painted is
//! tessellated as for the screen and filled in on the CPU by a small
//! software rasterizer of our own, and the picture is compared with a
//! golden PNG under `app/tests/snapshots/<system>/`. Pixel for pixel the
//! same on every run, so it runs on CI. See `docs/snapshots.md` for running
//! and updating them.
//!
//! Two checks need no pictures: every text drawn reads against what it was
//! drawn over (contrast 3:1 or more; the ones already known are listed
//! beside the goldens), and no picture is drawn over the waveform (the
//! theme's art goes behind it).
//!
//! The idea (scripted states of the running app, compared with saved
//! screenshots) is from storytold/craft-libs; none of its code is used.

use std::collections::HashMap;
use std::path::PathBuf;

use egui::epaint::{self, ClippedPrimitive, ClippedShape, Primitive, Vertex};
use egui::{
    pos2, vec2, Color32, Rect, Shape, TextureFilter, TextureId, TextureOptions, TextureWrapMode,
};

use crate::state::{Mode, State};
use crate::theme::Theme;
use crate::ui::App;

// ------------------------------------------------------------ rasterizer

/// A texture as the GPU would hold it: premultiplied colour, 0..1, in
/// gamma space (egui blends there, as its renderers do).
struct Texture {
    size: [usize; 2],
    px: Vec<[f32; 4]>,
    opts: TextureOptions,
}

fn unit(c: Color32) -> [f32; 4] {
    let [r, g, b, a] = c.to_array();
    [
        r as f32 / 255.0,
        g as f32 / 255.0,
        b as f32 / 255.0,
        a as f32 / 255.0,
    ]
}

impl Texture {
    fn texel(&self, x: i64, y: i64) -> [f32; 4] {
        let [w, h] = [self.size[0] as i64, self.size[1] as i64];
        let wrap = |i: i64, n: i64| -> i64 {
            match self.opts.wrap_mode {
                TextureWrapMode::ClampToEdge => i.clamp(0, n - 1),
                TextureWrapMode::Repeat => i.rem_euclid(n),
                TextureWrapMode::MirroredRepeat => {
                    let m = i.rem_euclid(2 * n);
                    if m < n {
                        m
                    } else {
                        2 * n - 1 - m
                    }
                }
            }
        };
        self.px[(wrap(y, h) * w + wrap(x, w)) as usize]
    }

    fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        if self.size[0] == 0 || self.size[1] == 0 {
            return [1.0; 4];
        }
        let (w, h) = (self.size[0] as f32, self.size[1] as f32);
        match self.opts.magnification {
            TextureFilter::Nearest => self.texel((u * w).floor() as i64, (v * h).floor() as i64),
            TextureFilter::Linear => {
                let x = u * w - 0.5;
                let y = v * h - 0.5;
                let (x0, y0) = (x.floor(), y.floor());
                let (fx, fy) = (x - x0, y - y0);
                let (x0, y0) = (x0 as i64, y0 as i64);
                let a = self.texel(x0, y0);
                let b = self.texel(x0 + 1, y0);
                let c = self.texel(x0, y0 + 1);
                let d = self.texel(x0 + 1, y0 + 1);
                let mut o = [0.0; 4];
                for k in 0..4 {
                    let top = a[k] + (b[k] - a[k]) * fx;
                    let bottom = c[k] + (d[k] - c[k]) * fx;
                    o[k] = top + (bottom - top) * fy;
                }
                o
            }
        }
    }
}

/// The textures egui has uploaded, kept from frame to frame as a renderer
/// keeps them (the font atlas and the app's pictures).
#[derive(Default)]
struct Textures(HashMap<TextureId, Texture>);

impl Textures {
    fn set(&mut self, delta: &egui::TexturesDelta) {
        for (id, d) in &delta.set {
            let pixels: Vec<[f32; 4]> = match &d.image {
                egui::ImageData::Color(img) => img.pixels.iter().map(|&c| unit(c)).collect(),
                egui::ImageData::Font(f) => f.srgba_pixels(None).map(unit).collect(),
            };
            let size = d.image.size();
            match d.pos {
                None => {
                    self.0.insert(
                        *id,
                        Texture {
                            size,
                            px: pixels,
                            opts: d.options,
                        },
                    );
                }
                Some([x0, y0]) => {
                    if let Some(t) = self.0.get_mut(id) {
                        for y in 0..size[1] {
                            for x in 0..size[0] {
                                let (tx, ty) = (x0 + x, y0 + y);
                                if tx < t.size[0] && ty < t.size[1] {
                                    t.px[ty * t.size[0] + tx] = pixels[y * size[0] + x];
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn free(&mut self, delta: &egui::TexturesDelta) {
        for id in &delta.free {
            self.0.remove(id);
        }
    }
}

/// The picture being painted: premultiplied, 0..1, gamma space.
struct Canvas {
    w: usize,
    h: usize,
    px: Vec<[f32; 4]>,
}

fn edge(a: (f32, f32), b: (f32, f32), p: (f32, f32)) -> f32 {
    (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
}

/// Whether a pixel centre exactly on edge a->b counts (the top-left rule,
/// so two triangles sharing an edge never both paint a pixel on it).
fn owns(w: f32, a: (f32, f32), b: (f32, f32)) -> bool {
    if w != 0.0 {
        return w > 0.0;
    }
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    (dy == 0.0 && dx > 0.0) || dy < 0.0
}

impl Canvas {
    fn new(w: usize, h: usize) -> Canvas {
        Canvas {
            w,
            h,
            px: vec![[0.0, 0.0, 0.0, 1.0]; w * h],
        }
    }

    /// One primitive, clipped as egui's renderers clip (the clip rect in
    /// whole pixels).
    fn draw(&mut self, prim: &ClippedPrimitive, ppp: f32, tex: &Textures) {
        let Primitive::Mesh(mesh) = &prim.primitive else {
            // Paint callbacks draw with the GPU directly: not here.
            return;
        };
        let c = prim.clip_rect;
        let clip = [
            ((c.min.x * ppp).round().max(0.0) as usize).min(self.w),
            ((c.min.y * ppp).round().max(0.0) as usize).min(self.h),
            ((c.max.x * ppp).round().max(0.0) as usize).min(self.w),
            ((c.max.y * ppp).round().max(0.0) as usize).min(self.h),
        ];
        if clip[0] >= clip[2] || clip[1] >= clip[3] {
            return;
        }
        let t = tex.0.get(&mesh.texture_id);
        for i in mesh.indices.chunks_exact(3) {
            let v = [
                &mesh.vertices[i[0] as usize],
                &mesh.vertices[i[1] as usize],
                &mesh.vertices[i[2] as usize],
            ];
            self.triangle(clip, v, ppp, t);
        }
    }

    fn triangle(&mut self, clip: [usize; 4], v: [&Vertex; 3], ppp: f32, tex: Option<&Texture>) {
        let p = |v: &Vertex| (v.pos.x * ppp, v.pos.y * ppp);
        let (a, mut b, mut c) = (v[0], v[1], v[2]);
        let mut area = edge(p(a), p(b), p(c));
        if area == 0.0 || !area.is_finite() {
            return;
        }
        if area < 0.0 {
            std::mem::swap(&mut b, &mut c);
            area = -area;
        }
        let (pa, pb, pc) = (p(a), p(b), p(c));
        let x0 = pa.0.min(pb.0).min(pc.0).floor().max(clip[0] as f32) as usize;
        let y0 = pa.1.min(pb.1).min(pc.1).floor().max(clip[1] as f32) as usize;
        let x1 = (pa.0.max(pb.0).max(pc.0).ceil().max(0.0) as usize).min(clip[2]);
        let y1 = (pa.1.max(pb.1).max(pc.1).ceil().max(0.0) as usize).min(clip[3]);
        let (ca, cb, cc) = (unit(a.color), unit(b.color), unit(c.color));
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            for x in x0..x1 {
                let q = (x as f32 + 0.5, py);
                let w0 = edge(pb, pc, q);
                let w1 = edge(pc, pa, q);
                let w2 = edge(pa, pb, q);
                if !(owns(w0, pb, pc) && owns(w1, pc, pa) && owns(w2, pa, pb)) {
                    continue;
                }
                let (l0, l1, l2) = (w0 / area, w1 / area, w2 / area);
                let mut s = [0.0f32; 4];
                for k in 0..4 {
                    s[k] = ca[k] * l0 + cb[k] * l1 + cc[k] * l2;
                }
                if let Some(t) = tex {
                    let u = a.uv.x * l0 + b.uv.x * l1 + c.uv.x * l2;
                    let w = a.uv.y * l0 + b.uv.y * l1 + c.uv.y * l2;
                    let tx = t.sample(u, w);
                    for k in 0..4 {
                        s[k] *= tx[k];
                    }
                }
                // Premultiplied "over", as egui asks of its renderers.
                let d = &mut self.px[y * self.w + x];
                let keep = 1.0 - s[3].clamp(0.0, 1.0);
                for k in 0..4 {
                    d[k] = (s[k] + d[k] * keep).clamp(0.0, 1.0);
                }
            }
        }
    }

    /// The mean colour (0..1) over a rect in pixels.
    fn mean(&self, r: [usize; 4]) -> Option<[f32; 3]> {
        let mut sum = [0.0f64; 3];
        let mut n = 0usize;
        for y in r[1]..r[3].min(self.h) {
            for x in r[0]..r[2].min(self.w) {
                let p = self.px[y * self.w + x];
                for k in 0..3 {
                    sum[k] += p[k] as f64;
                }
                n += 1;
            }
        }
        (n > 0).then(|| {
            [
                (sum[0] / n as f64) as f32,
                (sum[1] / n as f64) as f32,
                (sum[2] / n as f64) as f32,
            ]
        })
    }

    fn to_image(&self) -> image::RgbaImage {
        let mut out = image::RgbaImage::new(self.w as u32, self.h as u32);
        for (o, p) in out.pixels_mut().zip(&self.px) {
            let q = |f: f32| (f * 255.0).round().clamp(0.0, 255.0) as u8;
            *o = image::Rgba([q(p[0]), q(p[1]), q(p[2]), 255]);
        }
        out
    }
}

// ------------------------------------------------------------ the checks' data

/// A text as drawn, and the colour it was drawn over.
struct TextSeen {
    text: String,
    rect: Rect,
    fg: [f32; 3],
    bg: [f32; 3],
    /// Painted over later by something opaque (a window over it): out of
    /// sight, so not checked.
    covered: bool,
}

impl TextSeen {
    fn contrast(&self) -> f32 {
        contrast(self.fg, self.bg)
    }
}

/// WCAG relative luminance of a gamma-space colour (0..1).
fn luminance(c: [f32; 3]) -> f32 {
    let lin = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

fn contrast(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// The text's main colour (the one on most of its letters), unmultiplied,
/// and how opaque it is drawn.
fn text_color(t: &epaint::TextShape) -> (Color32, f32) {
    let job = &t.galley.job;
    let mut best: Option<(usize, Color32)> = None;
    for s in &job.sections {
        let n = job.text[s.byte_range.clone()]
            .chars()
            .filter(|c| !c.is_whitespace())
            .count();
        let col = match t.override_text_color {
            Some(o) => o,
            None if s.format.color == Color32::PLACEHOLDER => t.fallback_color,
            None => s.format.color,
        };
        if !matches!(best, Some((m, _)) if m >= n) {
            best = Some((n, col));
        }
    }
    let col = best.map_or(t.fallback_color, |b| b.1);
    let a = col.a() as f32 / 255.0 * t.opacity_factor;
    (col, a)
}

/// Same colour, ignoring alpha (premultiplied colours unmultiplied).
fn same_rgb(c: Color32, rgb: [u8; 3]) -> bool {
    if c.a() == 0 {
        return false;
    }
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    [r, g, b]
        .iter()
        .zip(rgb)
        .all(|(&x, y)| (x as i32 - y as i32).abs() <= 3)
}

/// What a scene painted, and what the checks found on the way.
struct Painted {
    image: image::RgbaImage,
    texts: Vec<TextSeen>,
    /// The waveform lanes' ground, if one was painted.
    wave_area: Option<Rect>,
    /// Pictures painted over the waveform, after it.
    over_wave: Vec<String>,
}

/// Every shape on its own, in paint order (nested lists flattened).
fn flatten(shapes: Vec<ClippedShape>) -> Vec<ClippedShape> {
    fn walk(clip: Rect, s: Shape, out: &mut Vec<ClippedShape>) {
        match s {
            Shape::Vec(v) => v.into_iter().for_each(|s| walk(clip, s, out)),
            Shape::Noop => {}
            s => out.push(ClippedShape {
                clip_rect: clip,
                shape: s,
            }),
        }
    }
    let mut out = Vec::new();
    for c in shapes {
        walk(c.clip_rect, c.shape, &mut out);
    }
    out
}

/// Paints the frame shape by shape, noting each text's background just
/// before it is drawn, and where pictures land against the waveform.
fn paint(
    ctx: &egui::Context,
    shapes: Vec<ClippedShape>,
    ppp: f32,
    tex: &Textures,
    size: [usize; 2],
    theme: &Theme,
) -> Painted {
    let mut canvas = Canvas::new(size[0], size[1]);
    let shapes = flatten(shapes);
    let (font_size, discs) = ctx.fonts(|f| {
        let atlas = f.texture_atlas();
        let a = atlas.lock();
        (a.size(), a.prepared_discs())
    });
    let opts = ctx.tessellation_options(|o| *o);
    let mut tess = epaint::Tessellator::new(ppp, opts, font_size, discs);
    // The lanes' ground: the largest rect filled with the theme's
    // waveform background.
    let wave_area = shapes
        .iter()
        .filter_map(|c| match &c.shape {
            Shape::Rect(r) if same_rgb(r.fill, theme.wave_background) && r.fill.a() == 255 => {
                Some(r.rect.intersect(c.clip_rect))
            }
            _ => None,
        })
        .filter(|r| r.width() > 200.0 && r.height() > 60.0)
        .max_by(|a, b| a.area().total_cmp(&b.area()));
    let mut wave_drawn = false;
    let mut over_wave = Vec::new();
    let mut texts = Vec::new();
    let mut prims = Vec::new();
    for c in shapes {
        let clip = c.clip_rect;
        match &c.shape {
            Shape::Text(t) => {
                let r = t.galley.rect.translate(t.pos.to_vec2()).intersect(clip);
                let (col, a) = text_color(t);
                let s = t.galley.text();
                // Halos and other see-through copies, and text dimmed as
                // disabled, are not held to the contrast of a label.
                if r.is_positive()
                    && r.area() >= 4.0
                    && a >= 0.6
                    && s.chars().any(|c| c.is_alphanumeric())
                {
                    let px = [
                        (r.min.x * ppp).floor().max(0.0) as usize,
                        (r.min.y * ppp).floor().max(0.0) as usize,
                        (r.max.x * ppp).ceil().max(0.0) as usize,
                        (r.max.y * ppp).ceil().max(0.0) as usize,
                    ];
                    if let Some(bg) = canvas.mean(px) {
                        let [fr, fg, fb, _] = col.to_srgba_unmultiplied();
                        let f = [fr as f32 / 255.0, fg as f32 / 255.0, fb as f32 / 255.0];
                        let mut seen = [0.0; 3];
                        for k in 0..3 {
                            seen[k] = bg[k] * (1.0 - a) + f[k] * a;
                        }
                        texts.push(TextSeen {
                            text: s.to_string(),
                            rect: r,
                            fg: seen,
                            bg,
                            covered: false,
                        });
                    }
                }
            }
            shape => {
                if let Shape::Rect(r) = shape {
                    if r.fill.a() == 255 {
                        let cover = r.rect.intersect(clip);
                        for t in texts.iter_mut().filter(|t: &&mut TextSeen| !t.covered) {
                            if cover.contains_rect(t.rect.shrink(0.5)) {
                                t.covered = true;
                            }
                        }
                    }
                }
                if let Some(w) = wave_area {
                    let b = shape.visual_bounding_rect().intersect(clip);
                    let inside = w.expand(1.0).contains_rect(b) && b.is_positive();
                    let wave_colored = |col: Color32| {
                        same_rgb(col, theme.wave_peak) || same_rgb(col, theme.wave_centre)
                    };
                    let picture = match shape {
                        Shape::Mesh(m) if m.texture_id != TextureId::default() => {
                            Some(format!("{:?}", m.texture_id))
                        }
                        Shape::Rect(r) if r.fill_texture_id != TextureId::default() => {
                            Some(format!("{:?}", r.fill_texture_id))
                        }
                        _ => None,
                    };
                    if let Some(p) = picture {
                        let o = b.intersect(w);
                        if wave_drawn && o.is_positive() && o.area() > 16.0 {
                            over_wave.push(format!("{p} at {:?}", b));
                        }
                    } else if inside && !wave_drawn {
                        wave_drawn = match shape {
                            Shape::Mesh(m) => m.vertices.iter().any(|v| wave_colored(v.color)),
                            Shape::Path(p) => match p.stroke.color {
                                epaint::ColorMode::Solid(col) => wave_colored(col),
                                _ => false,
                            },
                            _ => false,
                        };
                    }
                }
            }
        }
        prims.clear();
        tess.tessellate_clipped_shape(c, &mut prims);
        for p in &prims {
            canvas.draw(p, ppp, tex);
        }
    }
    texts.retain(|t| !t.covered);
    Painted {
        image: canvas.to_image(),
        texts,
        wave_area,
        over_wave,
    }
}

// ------------------------------------------------------------ scenes

/// The window in points; painted at 0.75 pixels to the point, so the
/// pictures are 960 x 600.
const POINTS: [f32; 2] = [1280.0, 800.0];
const PPP: f32 = 0.75;
const PIXELS: [usize; 2] = [960, 600];
/// Every frame is at this time, so nothing driven by the clock moves.
const TIME: f64 = 1000.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Scene {
    Waveform,
    Multitrack,
    Settings,
}

impl Scene {
    fn key(self) -> &'static str {
        match self {
            Scene::Waveform => "waveform",
            Scene::Multitrack => "multitrack",
            Scene::Settings => "settings",
        }
    }
}

/// A theme as shot: its file key, the theme, and the Mall phase held.
struct Look {
    key: &'static str,
    theme: Theme,
    phase: &'static str,
}

fn looks(scene: Scene) -> Vec<Look> {
    let mut v = vec![
        Look {
            key: "zero-point",
            theme: Theme::zero_point(),
            phase: "day",
        },
        Look {
            key: "mall-pastel-95",
            theme: Theme::mall_pastel_95(),
            phase: "day",
        },
        Look {
            key: "grey-desktop-95",
            theme: Theme::grey_desktop_95(),
            phase: "day",
        },
        Look {
            key: "studio-lite",
            theme: Theme::studio_lite(),
            phase: "day",
        },
    ];
    // Dusk (the day and night pictures cross-faded) where the art shows.
    if scene == Scene::Waveform {
        v.insert(
            2,
            Look {
                key: "mall-pastel-95-dusk",
                theme: Theme::mall_pastel_95(),
                phase: "dusk",
            },
        );
    }
    v
}

/// A test file: a sine for the first half, then noise (from a fixed seed),
/// the right channel a fifth up.
/// A mix with sounds all over the picture: most in the middle, some to
/// each side, a little out of phase.
fn placed_audio() -> af2_core::AudioBuffer {
    let rate = 48_000u32;
    let mut b = af2_core::AudioBuffer::new(rate, 2, rate as usize * 4);
    let mut add = |hz: f64, level: f64, at: f64, flip: f64| {
        let turn = (at + 1.0) * std::f64::consts::FRAC_PI_4;
        for i in 0..rate as usize * 4 {
            let v = level * (std::f64::consts::TAU * hz * i as f64 / rate as f64).sin();
            b.channels[0][i] += (v * turn.cos()) as f32;
            b.channels[1][i] += (v * turn.sin() * flip) as f32;
        }
    };
    for k in 1..20 {
        let n = f64::from(k);
        add(220.0 * n, 0.25 / n, 0.03 * (n * 1.7).sin(), 1.0);
        add(311.0 * n, 0.12 / n, -0.6 + 0.12 * (n * 2.3).sin(), 1.0);
        add(415.0 * n, 0.1 / n, 0.75 + 0.1 * (n * 1.1).sin(), 1.0);
        add(277.0 * n, 0.04 / n, 0.2 * (n * 0.9).sin(), 1.0);
    }
    add(1_250.0, 0.04, 0.0, -1.0);
    add(2_900.0, 0.02, 0.1, -1.0);
    b
}

fn test_audio() -> af2_core::AudioBuffer {
    let rate = 48_000u32;
    let n = rate as usize * 4;
    let mut b = af2_core::AudioBuffer::new(rate, 2, n);
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    for i in 0..n {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let noise = ((seed >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 0.9;
        let t = i as f64 / rate as f64;
        for ch in 0..2 {
            let hz = if ch == 0 { 440.0 } else { 660.0 };
            b.channels[ch][i] = if i < n / 2 {
                (0.6 * (std::f64::consts::TAU * hz * t).sin()) as f32
            } else {
                noise
            };
        }
    }
    b
}

/// Fonts that are the same on every machine: egui's own (the app adds the
/// system's Japanese, symbol and 1995 faces where it finds them), under
/// the family names the app asks for.
fn fixed_fonts(ctx: &egui::Context) {
    let mut f = egui::FontDefinitions::default();
    let prop = f.families[&egui::FontFamily::Proportional].clone();
    for name in [crate::skin::BOLD, crate::skin::JP] {
        f.families
            .insert(egui::FontFamily::Name(name.into()), prop.clone());
    }
    ctx.set_fonts(f);
}

struct Shooter {
    ctx: egui::Context,
    app: App,
    textures: Textures,
    settings: Option<crate::settings::SettingsUi>,
}

impl Shooter {
    fn new(scene: Scene, look: &Look) -> Shooter {
        let mut st = State::new();
        // No audio device: the status bar would name this machine's.
        st.engine = None;
        st.engine_error = None;
        // ...and never tries the device again during the shot ("Audio is
        // back: playing through...").
        let _ = st
            .audio_retry
            .due(std::time::Instant::now() + std::time::Duration::from_secs(86_400));
        // The test profile is shared by every test in the process, and
        // some save to it: everything read from it back to the defaults.
        st.prefs = Default::default();
        st.level_hud = Default::default();
        st.visuals_mode = 0;
        st.phase = Default::default();
        st.viz = Default::default();
        st.zoom = Default::default();
        st.prefs.splashes = false;
        st.prefs.jingle = false;
        st.prefs.theme_motion = false;
        st.prefs.mall_phase = look.phase.into();
        st.workspace = crate::workspace::Workspace::Music;
        st.show_theme(look.theme.clone());
        // Never the colours a test elsewhere saved for this theme.
        st.hues = None;
        st.theme = look.theme.clone();
        match scene {
            Scene::Waveform => {
                let id = st.add_doc("Sine and noise.wav".into(), None, test_audio());
                st.current = Some(id);
                st.mode = Mode::Waveform;
                if let Some(d) = st.doc_mut() {
                    d.spectral = true;
                }
            }
            Scene::Multitrack => crate::overlap::demo(&mut st),
            Scene::Settings => st.mode = Mode::Waveform,
        }
        let ctx = egui::Context::default();
        st.theme.apply(&ctx);
        fixed_fonts(&ctx);
        let settings = (scene == Scene::Settings).then(|| {
            let mut s = crate::settings::SettingsUi::default();
            s.open();
            s
        });
        Shooter {
            ctx,
            app: App::headless(st),
            textures: Textures::default(),
            settings,
        }
    }

    fn frame(&mut self) -> egui::FullOutput {
        // Animations land at once (time stands still).
        self.ctx.style_mut(|s| s.animation_time = 0.0);
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                pos2(0.0, 0.0),
                vec2(POINTS[0], POINTS[1]),
            )),
            time: Some(TIME),
            focused: true,
            ..Default::default()
        };
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(PPP);
        let app = &mut self.app;
        let settings = &mut self.settings;
        let out = self.ctx.run(input, |ctx| {
            app.update_ui(ctx);
            if let Some(s) = settings {
                s.show(ctx, &mut app.st);
            }
        });
        self.textures.set(&out.textures_delta);
        out
    }

    /// Frames until two in a row paint the same (pictures decode on
    /// threads of their own), then the last one painted.
    fn shoot(&mut self) -> Painted {
        let mut last: Option<u64> = None;
        let mut steady = 0;
        let mut out = self.frame();
        // Long enough for pictures to decode on a busy machine.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        for n in 0.. {
            assert!(
                std::time::Instant::now() < deadline,
                "the window never stopped changing: something moves with no time passing"
            );
            let sig = signature(&out);
            let decoding = crate::pictures::DECODING.load(std::sync::atomic::Ordering::SeqCst) > 0;
            if last == Some(sig) && out.textures_delta.set.is_empty() && !decoding {
                steady += 1;
            } else {
                steady = 0;
            }
            if steady >= 2 && n >= 4 {
                break;
            }
            last = Some(sig);
            if steady == 0 && n >= 3 {
                std::thread::sleep(std::time::Duration::from_millis(3));
            }
            self.textures.free(&out.textures_delta);
            out = self.frame();
        }
        let theme = self.app.st.theme.clone();
        paint(
            &self.ctx,
            out.shapes,
            out.pixels_per_point,
            &self.textures,
            PIXELS,
            &theme,
        )
    }
}

/// Where everything was painted, cheaply: enough to see a frame change.
fn signature(out: &egui::FullOutput) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    out.shapes.len().hash(&mut h);
    for c in &out.shapes {
        for f in [c.clip_rect.min, c.clip_rect.max] {
            f.x.to_bits().hash(&mut h);
            f.y.to_bits().hash(&mut h);
        }
        let r = c.shape.visual_bounding_rect();
        for f in [r.min, r.max] {
            f.x.to_bits().hash(&mut h);
            f.y.to_bits().hash(&mut h);
        }
        if let Shape::Mesh(m) = &c.shape {
            m.vertices.len().hash(&mut h);
            m.texture_id.hash(&mut h);
        }
        if let Shape::Text(t) = &c.shape {
            t.galley.text().hash(&mut h);
        }
    }
    h.finish()
}

// ------------------------------------------------------------ goldens

/// Off by more than this in a channel (0..255), a pixel differs...
const PIXEL_TOLERANCE: u8 = 24;
/// ...and more than this share of differing pixels fails.
const SHARE_TOLERANCE: f64 = 0.004;
/// Text below this contrast with what it is drawn on is flagged.
const MIN_CONTRAST: f32 = 3.0;

/// The goldens for this system: a few things on screen differ by system
/// (the Settings window's Windows and Linux sections, Cmd on a Mac), so
/// each keeps its own (`windows`, `linux`, `macos`).
fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("snapshots")
        .join(std::env::consts::OS)
}

/// Where failed shots go: `<target>/snapshots`.
fn out_dir() -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("target")
        });
    let d = target.join("snapshots");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn updating() -> bool {
    std::env::var("AF2_SNAPSHOT_UPDATE").is_ok_and(|v| v == "1")
}

fn save_png(img: &image::RgbaImage, path: &std::path::Path) {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    use image::ImageEncoder;
    let mut bytes = Vec::new();
    PngEncoder::new_with_quality(&mut bytes, CompressionType::Best, FilterType::Adaptive)
        .write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgba8,
        )
        .expect("PNG encodes");
    std::fs::write(path, bytes).unwrap_or_else(|e| panic!("writing {}: {e}", path.display()));
}

/// The pixels off by more than the tolerance, and a picture of them (red
/// over the golden, greyed).
fn diff(a: &image::RgbaImage, b: &image::RgbaImage) -> (usize, image::RgbaImage) {
    let mut n = 0;
    let mut out = image::RgbaImage::new(a.width(), a.height());
    for ((pa, pb), o) in a.pixels().zip(b.pixels()).zip(out.pixels_mut()) {
        let off = (0..3).any(|k| pa[k].abs_diff(pb[k]) > PIXEL_TOLERANCE);
        if off {
            n += 1;
            *o = image::Rgba([255, 0, 64, 255]);
        } else {
            let g = ((pb[0] as u32 + pb[1] as u32 + pb[2] as u32) / 3 / 3 + 170) as u8;
            *o = image::Rgba([g, g, g, 255]);
        }
    }
    (n, out)
}

/// Compares with the golden (or writes it with AF2_SNAPSHOT_UPDATE=1);
/// a problem as text.
fn check_golden(name: &str, img: &image::RgbaImage) -> Option<String> {
    let golden = golden_dir().join(format!("{name}.png"));
    if updating() {
        let _ = std::fs::create_dir_all(golden_dir());
        save_png(img, &golden);
        return None;
    }
    let actual = out_dir().join(format!("{name}-actual.png"));
    if !golden_dir().is_dir() {
        // No goldens made on this system yet: nothing to compare with.
        return None;
    }
    let Ok(want) = image::open(&golden) else {
        save_png(img, &actual);
        return Some(format!(
            "{name}: no golden at {} (run with AF2_SNAPSHOT_UPDATE=1 to make it); this run's shot: {}",
            golden.display(),
            actual.display()
        ));
    };
    let want = want.to_rgba8();
    if want.dimensions() != img.dimensions() {
        save_png(img, &actual);
        return Some(format!(
            "{name}: golden is {:?}, shot is {:?}; shot: {}",
            want.dimensions(),
            img.dimensions(),
            actual.display()
        ));
    }
    let (n, d) = diff(img, &want);
    let share = n as f64 / (img.width() * img.height()) as f64;
    if share > SHARE_TOLERANCE {
        let dp = out_dir().join(format!("{name}-diff.png"));
        save_png(img, &actual);
        save_png(&d, &dp);
        return Some(format!(
            "{name}: {:.2}% of pixels differ (allowed {:.2}%)\n  golden: {}\n  actual: {}\n  diff:   {}",
            share * 100.0,
            SHARE_TOLERANCE * 100.0,
            golden.display(),
            actual.display(),
            dp.display()
        ));
    }
    None
}

/// The texts already known to read poorly in a scene, one `<shot>`, a tab, `<text>`
/// a line (`#` starts a comment): `contrast-<scene>.txt` beside the goldens.
/// A new one fails; AF2_SNAPSHOT_UPDATE=1 rewrites the list with this
/// run's, so fixing one shows as a line gone in the diff.
fn known_low_contrast(scene: Scene) -> (PathBuf, std::collections::BTreeSet<String>) {
    let path = golden_dir().join(format!("contrast-{}.txt", scene.key()));
    let set = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect();
    (path, set)
}

fn hex(c: [f32; 3]) -> String {
    let q = |v: f32| (v * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", q(c[0]), q(c[1]), q(c[2]))
}

/// Runs a scene under each of its looks: the goldens and both checks.
/// All problems are gathered, then reported together.
fn run(scene: Scene) {
    if !golden_dir().is_dir() && !updating() {
        eprintln!(
            "no goldens for {} yet ({}): only the waveform check runs \
             (AF2_SNAPSHOT_UPDATE=1 makes them)",
            std::env::consts::OS,
            golden_dir().display()
        );
    }
    let (known_path, known) = known_low_contrast(scene);
    let mut low = std::collections::BTreeSet::new();
    let mut problems = Vec::new();
    for look in looks(scene) {
        let name = format!("{}-{}", scene.key(), look.key);
        let painted = Shooter::new(scene, &look).shoot();
        if let Some(p) = check_golden(&name, &painted.image) {
            problems.push(p);
        }
        for t in painted.texts.iter().filter(|t| t.contrast() < MIN_CONTRAST) {
            let key = format!("{name}\t{}", t.text.replace(['\t', '\n'], " "));
            if !known.contains(&key) && !updating() && golden_dir().is_dir() {
                problems.push(format!(
                    "{name}: text {:?} at ({:.0}, {:.0}) reads {:.2}:1 ({} on {}), under {MIN_CONTRAST}:1",
                    t.text,
                    t.rect.min.x,
                    t.rect.min.y,
                    t.contrast(),
                    hex(t.fg),
                    hex(t.bg)
                ));
            }
            low.insert(key);
        }
        if scene == Scene::Waveform {
            if painted.wave_area.is_none() {
                problems.push(format!("{name}: no waveform lanes found to check"));
            }
            for p in &painted.over_wave {
                problems.push(format!("{name}: a picture is drawn over the waveform: {p}"));
            }
        }
    }
    if updating() {
        let mut out = String::from(
            "# Texts under 3:1 contrast, known (see docs/snapshots.md). Written by\n\
             # AF2_SNAPSHOT_UPDATE=1; a fixed one drops out of the list.\n",
        );
        // Notes written by hand (why a text is left as it is: lines
        // starting "## ") are kept.
        for l in std::fs::read_to_string(&known_path)
            .unwrap_or_default()
            .lines()
        {
            if l.starts_with("## ") {
                out.push_str(l.trim_end_matches('\r'));
                out.push('\n');
            }
        }
        for k in &low {
            out.push_str(k);
            out.push('\n');
        }
        let _ = std::fs::write(&known_path, out);
    } else {
        for gone in known.difference(&low) {
            eprintln!(
                "now reads fine (drop it from {}): {gone}",
                known_path.display()
            );
        }
    }
    assert!(
        problems.is_empty(),
        "{} screenshot problem(s):\n{}",
        problems.len(),
        problems.join("\n")
    );
}

#[test]
fn waveform_editor_with_its_spectrogram_looks_as_it_did() {
    run(Scene::Waveform);
}

#[test]
fn multitrack_with_tracks_and_clips_looks_as_it_did() {
    run(Scene::Multitrack);
}

#[test]
fn settings_window_looks_as_it_did() {
    run(Scene::Settings);
}

// ------------------------------------------------------------ the rasterizer itself

#[test]
fn two_triangles_sharing_an_edge_paint_each_pixel_once() {
    // Half-transparent white over black: a pixel painted twice would be
    // brighter than one painted once.
    let mut mesh = epaint::Mesh::default();
    let col = Color32::from_rgba_premultiplied(128, 128, 128, 128);
    mesh.add_colored_rect(Rect::from_min_max(pos2(1.0, 1.0), pos2(7.3, 6.0)), col);
    // And a diagonal split of its own, to test a slanted shared edge.
    let mut tri = epaint::Mesh::default();
    for p in [
        pos2(10.0, 0.0),
        pos2(20.0, 0.0),
        pos2(20.0, 10.0),
        pos2(10.0, 10.0),
    ] {
        tri.colored_vertex(p, col);
    }
    tri.add_triangle(0, 1, 2);
    tri.add_triangle(0, 2, 3);
    let mut c = Canvas::new(24, 12);
    let tex = Textures::default();
    for m in [mesh, tri] {
        c.draw(
            &ClippedPrimitive {
                clip_rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(24.0, 12.0)),
                primitive: Primitive::Mesh(m),
            },
            1.0,
            &tex,
        );
    }
    let once = 128.0 / 255.0;
    for y in 0..12 {
        for x in 0..24 {
            let v = c.px[y * 24 + x][0];
            let inside =
                (1..7).contains(&x) && (1..6).contains(&y) || (10..20).contains(&x) && y < 10;
            let want = if inside { once } else { 0.0 };
            assert!(
                (v - want).abs() < 1e-4,
                "pixel ({x}, {y}) is {v}, not {want}"
            );
        }
    }
}

#[test]
fn contrast_is_measured_as_wcag_does() {
    assert!((contrast([0.0; 3], [1.0; 3]) - 21.0).abs() < 0.01);
    assert!((contrast([0.5; 3], [0.5; 3]) - 1.0).abs() < 1e-6);
    // #767676 on white is the classic 4.5:1.
    let g = 0x76 as f32 / 255.0;
    assert!((contrast([g; 3], [1.0; 3]) - 4.54).abs() < 0.02);
}

#[test]
fn a_picture_painted_after_the_waveform_is_caught() {
    let th = Theme::zero_point();
    let ctx = egui::Context::default();
    let _ = ctx.run(Default::default(), |_| {});
    let lanes = Rect::from_min_size(pos2(10.0, 10.0), vec2(400.0, 200.0));
    let mut wave = epaint::Mesh::default();
    wave.add_colored_rect(lanes.shrink(20.0), crate::theme::c(th.wave_peak));
    let mut art = epaint::Mesh::with_texture(TextureId::Managed(7));
    art.add_rect_with_uv(
        Rect::from_min_size(pos2(100.0, 50.0), vec2(80.0, 80.0)),
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    let clip = Rect::from_min_size(pos2(0.0, 0.0), vec2(500.0, 300.0));
    let shot = |order: Vec<Shape>| {
        let mut shapes = vec![ClippedShape {
            clip_rect: clip,
            shape: Shape::rect_filled(lanes, 0.0, crate::theme::c(th.wave_background)),
        }];
        shapes.extend(order.into_iter().map(|shape| ClippedShape {
            clip_rect: clip,
            shape,
        }));
        paint(&ctx, shapes, 1.0, &Textures::default(), [500, 300], &th)
    };
    let behind = shot(vec![Shape::mesh(art.clone()), Shape::mesh(wave.clone())]);
    assert_eq!(behind.wave_area, Some(lanes));
    assert!(behind.over_wave.is_empty(), "{:?}", behind.over_wave);
    let over = shot(vec![Shape::mesh(wave), Shape::mesh(art)]);
    assert_eq!(over.over_wave.len(), 1, "{:?}", over.over_wave);
}

// ------------------------------------------------------------ plug-in panel

/// The generic plug-in panel (a plug-in with no window of its own) in two
/// dark themes and a light one: every text reads (3:1 or more). No golden yet:
/// the pictures go to `<target>/snapshots/plugin-face-*.png` to look at.
#[test]
fn plugin_device_panel_reads_on_dark_and_light_themes() {
    use af2_vst3::protocol::{ClassInfo, ParamInfo};
    let f = af2_vst3::Found {
        bundle: PathBuf::from("Test.vst3"),
        info: ClassInfo {
            cid: "00".into(),
            name: "Test Synth".into(),
            vendor: "Test Maker".into(),
            version: "1.0".into(),
            sub_categories: "Fx|Dynamics".into(),
            ..Default::default()
        },
    };
    let params: Vec<ParamInfo> = (0..40u32)
        .map(|i| ParamInfo {
            id: i,
            title: format!(
                "{} {}",
                ["Osc", "Filter", "Amp"][(i % 3) as usize],
                ["Level", "Tone", "Mode", "Voices", "On"][(i % 5) as usize]
            ),
            units: String::new(),
            steps: [0, 0, 2, 8, 1][(i % 5) as usize],
            default: 0.3,
            hidden: false,
            module: String::new(),
        })
        .collect();
    let mut problems = Vec::new();
    for (key, th) in [
        ("zero-point", Theme::zero_point()),
        ("studio-lite", Theme::studio_lite()),
        ("grey-desktop-95", Theme::grey_desktop_95()),
    ] {
        let ctx = egui::Context::default();
        th.apply(&ctx);
        fixed_fonts(&ctx);
        let mut textures = Textures::default();
        let face_key = format!("snapshot-face-{key}");
        let mut out = None;
        for _ in 0..4 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(720.0, 640.0))),
                time: Some(TIME),
                focused: true,
                ..Default::default()
            };
            let o = ctx.run(input, |ctx| {
                crate::widgets::set_theme(ctx, &th);
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::plugin_face::header(ui, &th, &f, crate::plugin_face::Run::Running);
                    let fetch = || params.clone();
                    let value = |p: &ParamInfo| p.default;
                    let src = crate::plugin_face::Source {
                        key: &face_key,
                        sig: 1,
                        fetch: &fetch,
                        value: &value,
                    };
                    crate::plugin_face::panel(ui, &th, &src);
                });
            });
            textures.set(&o.textures_delta);
            out = Some(o);
        }
        let o = out.unwrap();
        let painted = paint(
            &ctx,
            o.shapes,
            o.pixels_per_point,
            &textures,
            [720, 640],
            &th,
        );
        save_png(
            &painted.image,
            &out_dir().join(format!("plugin-face-{key}.png")),
        );
        for t in painted.texts.iter().filter(|t| t.contrast() < MIN_CONTRAST) {
            problems.push(format!(
                "{key}: {:?} reads {:.2}:1 ({} on {})",
                t.text,
                t.contrast(),
                hex(t.fg),
                hex(t.bg)
            ));
        }
        assert!(
            painted.texts.iter().any(|t| t.text.contains("TEST SYNTH")),
            "{key}: no header"
        );
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

// ------------------------------------------------------------ native plug-ins

/// A studio-rooms reverb shape (16 parameters in four
/// sections, knobs, choices and switches; one switch with a long name).
struct RoomsReverb;

impl af2_plugin::Plugin for RoomsReverb {
    const INFO: af2_plugin::Info = af2_plugin::Info::new("org.test.rooms-reverb", "Rooms Reverb")
        .vendor("Tests")
        .category("Reverb");

    fn params() -> Vec<af2_plugin::Param> {
        use af2_plugin::Param;
        let rooms: Vec<String> = (1..=30).map(|k| format!("Room {k}")).collect();
        let rooms: Vec<&str> = rooms.iter().map(String::as_str).collect();
        vec![
            Param::choice(11, "Room", &rooms, 0).group("Room"),
            Param::choice(13, "Mic", &["Left", "Stereo", "Right"], 1).group("Room"),
            Param::toggle(12, "Show Room Picture", false).group("Room"),
            Param::new(5, "Pre Delay", 0.0, 999.0, 20.0)
                .unit("ms")
                .steps(999)
                .group("Room"),
            Param::new(6, "Decay", 0.0, 100.0, 100.0)
                .unit("%")
                .group("Room"),
            Param::new(0, "Input", -96.0, 6.0, 0.0)
                .unit("dB")
                .group("Input"),
            Param::toggle(15, "Mono", false).group("Input"),
            Param::new(14, "Width", 0.0, 100.0, 100.0)
                .unit("%")
                .group("Input"),
            Param::new(7, "HP Freq", 10.0, 20_000.0, 10.0)
                .unit("Hz")
                .log()
                .group("Tone"),
            Param::new(8, "Low", -12.0, 12.0, 0.0)
                .unit("dB")
                .group("Tone"),
            Param::new(9, "High", -12.0, 12.0, 0.0)
                .unit("dB")
                .group("Tone"),
            Param::new(10, "LP Freq", 40.0, 22_000.0, 22_000.0)
                .unit("Hz")
                .log()
                .group("Tone"),
            Param::new(1, "Dry", -96.0, 0.0, -96.0)
                .unit("dB")
                .group("Mix"),
            Param::new(2, "Wet", -96.0, 0.0, 0.0)
                .unit("dB")
                .group("Mix"),
            Param::toggle(3, "Solo Dry", false).group("Mix"),
            Param::toggle(4, "Solo Wet", false).group("Mix"),
        ]
    }

    fn new() -> Self {
        RoomsReverb
    }

    fn prepare(&mut self, _: f32, _: usize) {}

    fn process(&mut self, _: &mut af2_plugin::Context<'_>) {}
}

unsafe extern "C" fn rooms_reverb_entry(v: u32) -> *const af2_plugin::abi::Descriptor {
    af2_plugin::export::entry::<RoomsReverb>(v)
}

/// One frame of `f` on a fresh-looking screen `size` points big.
fn ui_frame(
    ctx: &egui::Context,
    size: egui::Vec2,
    f: impl FnMut(&egui::Context),
) -> egui::FullOutput {
    let mut input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)),
        time: Some(TIME),
        focused: true,
        ..Default::default()
    };
    input
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .native_pixels_per_point = Some(1.0);
    let mut f = f;
    ctx.run(input, |ctx| f(ctx))
}

/// The generic panel of a studio-rooms reverb plug-in in its effect window: the
/// window opens tall enough for the first section and its rows (it used
/// to open at its first size, the rows cut off under the header), stays
/// on the screen, and no switch's name runs under the next control.
#[test]
fn a_native_plug_ins_window_fits_its_controls_and_names_never_overlap() {
    let lib = af2_native::manager()
        .add_entry(rooms_reverb_entry, "rooms-reverb")
        .unwrap();
    let id = af2_native::effect_id(lib.id());
    let th = Theme::zero_point();
    for screen in [vec2(1280.0, 800.0), vec2(1024.0, 640.0)] {
        let mut st = State::new();
        st.engine = None;
        st.session = af2_core::Session::new("t", 48_000, 0);
        st.mode = Mode::Multitrack;
        st.add_track_kind(af2_core::TrackKind::Audio);
        st.session.tracks[0]
            .chain
            .push(crate::plugins::new_slot(&id));
        st.fx_windows.push((0, 0));
        let ctx = egui::Context::default();
        th.apply(&ctx);
        fixed_fonts(&ctx);
        let mut textures = Textures::default();
        let mut out = None;
        for _ in 0..6 {
            let o = ui_frame(&ctx, screen, |ctx| {
                crate::widgets::set_theme(ctx, &th);
                crate::rack::windows(ctx, &mut st);
            });
            textures.set(&o.textures_delta);
            out = Some(o);
        }
        let o = out.unwrap();
        let win = ctx
            .memory(|m| m.area_rect(egui::Id::new(("fx-window", 0u16, 0usize))))
            .expect("the effect window");
        let shown = Rect::from_min_size(pos2(0.0, 0.0), screen);
        assert!(
            shown.contains_rect(win),
            "{screen:?}: the window {win:?} leaves the screen"
        );
        // Every value of the first section (Room) reads in full, inside the
        // window and its clip.
        let shapes = flatten(o.shapes.clone());
        let seen = |want: &str| {
            shapes.iter().any(|c| match &c.shape {
                Shape::Text(t) if t.galley.text() == want => {
                    let r = t.galley.rect.translate(t.pos.to_vec2());
                    c.clip_rect.contains_rect(r.shrink(0.5)) && win.contains_rect(r)
                }
                _ => false,
            })
        };
        for want in ["Room 1", "Stereo", "20 ms", "100%", "ROOM"] {
            assert!(seen(want), "{screen:?}: {want:?} is not in view");
        }
        let painted = paint(
            &ctx,
            o.shapes,
            o.pixels_per_point,
            &textures,
            [screen.x as usize, screen.y as usize],
            &th,
        );
        save_png(
            &painted.image,
            &out_dir().join(format!("native-generic-window-{}.png", screen.x as u32)),
        );
    }
    // The controls stay in their cells: a switch's name is cut to fit.
    let d = af2_native::fresh_data(&lib);
    let mut ui = crate::feature_tests::Ui::new(1280.0, 800.0);
    let mut out = None;
    for _ in 0..3 {
        ui.frame(vec![], |ctx| {
            crate::widgets::set_theme(ctx, &th);
            egui::CentralPanel::default().show(ctx, |ui| {
                out = Some(crate::native_plugins::face(ui, &th, &lib, None, &d));
            });
        });
    }
    let out = out.unwrap();
    assert_eq!(out.cells.len(), 16);
    for (pid, cell, used) in &out.cells {
        assert!(
            cell.expand(0.5).contains_rect(*used),
            "control {pid} takes {used:?}, outside its cell {cell:?}"
        );
    }
    let texts = ui.texts();
    assert!(
        texts
            .iter()
            .any(|t| t.starts_with("Show Ro") && t.ends_with('…')),
        "the long switch name is cut: {texts:?}"
    );
}

/// The Drive example's own panel, drawn through the plug-in ABI by the
/// app's painter: a golden picture, and every text reads.
#[test]
fn the_drive_example_draws_its_own_panel() {
    unsafe extern "C" fn drive_entry(v: u32) -> *const af2_plugin::abi::Descriptor {
        af2_plugin::export::entry::<af2_drive::Drive>(v)
    }
    let lib = af2_native::manager()
        .add_entry(drive_entry, "drive")
        .unwrap();
    assert!(lib.info().has_editor);
    let d = af2_native::fresh_data(&lib);
    let inst = std::sync::Arc::new(af2_native::Instance::start(
        "snapshot-drive",
        lib,
        48_000,
        &d,
    ));
    let th = Theme::zero_point();
    let ctx = egui::Context::default();
    th.apply(&ctx);
    fixed_fonts(&ctx);
    assert!(crate::plugin_editor::available("snapshot-drive", &inst));
    let size = crate::plugin_editor::window_size(&ctx, "snapshot-drive", &inst).unwrap();
    // 420 x 200 at its preferred 1.5, plus the window's header.
    assert!(
        (size.x - 630.0 - 18.0).abs() < 0.5 && (size.y - 300.0 - 120.0).abs() < 0.5,
        "{size:?}"
    );
    let screen = vec2(630.0, 300.0);
    let mut textures = Textures::default();
    let mut out = None;
    for _ in 0..3 {
        let o = ui_frame(&ctx, screen, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none().fill(Color32::BLACK))
                .show(ctx, |ui| {
                    let edits = crate::plugin_editor::show(ui, "snapshot-drive", &inst, false);
                    assert!(edits.is_empty());
                });
        });
        textures.set(&o.textures_delta);
        out = Some(o);
    }
    let o = out.unwrap();
    let painted = paint(
        &ctx,
        o.shapes,
        o.pixels_per_point,
        &textures,
        [630, 300],
        &th,
    );
    let mut problems: Vec<String> = painted
        .texts
        .iter()
        .filter(|t| t.contrast() < MIN_CONTRAST)
        .map(|t| format!("{:?} reads {:.2}:1", t.text, t.contrast()))
        .collect();
    for want in ["DRIVE", "TUBE", "+12.0 dB", "MIX"] {
        if !painted.texts.iter().any(|t| t.text == want) {
            problems.push(format!("no {want:?}"));
        }
    }
    save_png(&painted.image, &out_dir().join("native-drive-panel.png"));
    problems.extend(check_golden("native-drive-panel", &painted.image));
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Notes over hiss through a noise reducer, for its graph to show.
fn show_noise(slot: &mut af2_core::EffectSlot) {
    use af2_fx::effects::restore;
    let mut s = 9u32;
    let mut hiss = move || {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        (s as f32 / u32::MAX as f32 - 0.5) * 0.01
    };
    let quiet: Vec<f32> = (0..48_000).map(|_| hiss()).collect();
    slot.data = Some(restore::profile_json(&[af2_dsp::denoise::Profile::learn(&quiet, 48_000)]));
    let Some(info) = af2_fx::info(&slot.effect) else { return };
    let set: Vec<(String, f64)> = info.params.iter().zip(&slot.values).map(|(p, v)| (p.key.to_string(), f64::from(*v))).collect();
    let p = af2_fx::Params::from_pairs(&info, &set);
    let Some(mut fx) = af2_fx::build_with(&slot.effect, 48_000, &p, slot.data.as_deref(), None) else { return };
    let mut x: Vec<f32> = (0..96_000)
        .flat_map(|i| {
            let t = i as f32 / 48_000.0;
            let v: f32 = (1..24).map(|h| (t * 147.0 * h as f32 * std::f32::consts::TAU).sin() * 0.08 / h as f32).sum();
            [v + hiss(), v + hiss()]
        })
        .collect();
    x.chunks_mut(1024).for_each(|b| fx.process(b));
}

/// Every built-in effect's window as a picture, for looking at by hand:
/// `cargo test -p audiform2 fx_gallery -- --ignored`, pictures in
/// `<target>/snapshots/fx-gallery/`. `AF2_GALLERY=af.notch,af.gain` shoots
/// only those ids; `AF2_GALLERY_THEMES=1` shoots each in every built-in
/// theme (`<name>-<theme>.png`) instead of Analog only.
/// `AF2_GALLERY_SET=reduction=20,curve4=-12` sets controls, and
/// `AF2_GALLERY_SOUND=1` gives the noise reducers something to show.
#[test]
#[ignore]
fn fx_gallery() {
    let dir = out_dir().join("fx-gallery");
    let _ = std::fs::create_dir_all(&dir);
    let only: Vec<String> = std::env::var("AF2_GALLERY")
        .map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    let themes: Vec<(String, Theme)> = if std::env::var_os("AF2_GALLERY_THEMES").is_some() {
        Theme::builtins()
            .into_iter()
            .map(|t| {
                let k: String = t
                    .name
                    .to_lowercase()
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                    .collect();
                (format!("-{k}"), t)
            })
            .collect()
    } else {
        vec![(String::new(), Theme::analog())]
    };
    let screen = vec2(1280.0, 800.0);
    for (_, list) in crate::fx::catalog() {
        for (id, name) in list {
            if af2_core::plugin::is_plugin(&id) {
                continue;
            }
            if !only.is_empty() && !only.contains(&id) {
                continue;
            }
            for (suffix, th) in &themes {
            let th = th.clone();
            let mut st = State::new();
            st.engine = None;
            st.theme = th.clone();
            st.session = af2_core::Session::new("t", 48_000, 0);
            st.mode = Mode::Multitrack;
            st.add_track_kind(af2_core::TrackKind::Audio);
            st.session.tracks[0].chain.push(crate::rack::new_slot(&id));
            {
                let slot = &mut st.session.tracks[0].chain[0];
                let info = af2_fx::info(&id);
                let at = |k: &str| info.as_ref().and_then(|i| i.params.iter().position(|p| p.key == k));
                for (k, v) in std::env::var("AF2_GALLERY_SET").unwrap_or_default().split(',').filter_map(|s| s.split_once('=')) {
                    if let (Some(k), Ok(v)) = (at(k), v.parse()) {
                        slot.values[k] = v;
                    }
                }
                if let Some(k) = at("meter").filter(|_| std::env::var_os("AF2_GALLERY_SOUND").is_some()) {
                    slot.values[k] = 1.0;
                    show_noise(slot);
                }
            }
            st.fx_windows.push((0, 0));
            // `AF2_GALLERY_BED=1`: on a 7.1.4 bed's master instead.
            if std::env::var_os("AF2_GALLERY_BED").is_some() {
                st.session.space = Some(af2_core::space::SpaceLayout::Surround714);
                st.session.master_chain.push(crate::rack::new_slot(&id));
                st.fx_windows = vec![(af2_engine::MASTER, 0)];
            }
            // `AF2_GALLERY_FILE=1`: on an open file, picked from the menu.
            if std::env::var_os("AF2_GALLERY_FILE").is_some() {
                st.mode = Mode::Waveform;
                st.current = Some(st.add_doc("a.wav".into(), None, af2_core::AudioBuffer::new(48_000, 2, 48_000)));
                st.menu_fx = vec![crate::rack::new_slot(&id)];
                st.fx_windows = vec![(crate::rack::MENU, 0)];
            }
            let ctx = egui::Context::default();
            th.apply(&ctx);
            fixed_fonts(&ctx);
            let mut textures = Textures::default();
            let mut out = None;
            ctx.style_mut(|s| s.animation_time = 0.0);
            for _ in 0..6 {
                let o = ui_frame(&ctx, screen, |ctx| {
                    crate::widgets::set_theme(ctx, &th);
                    crate::rack::windows(ctx, &mut st);
                });
                textures.set(&o.textures_delta);
                out = Some(o);
            }
            let o = out.unwrap();
            let painted = paint(
                &ctx,
                o.shapes,
                o.pixels_per_point,
                &textures,
                [1280, 800],
                &th,
            );
            let file: String = name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            save_png(&painted.image, &dir.join(format!("{file}{suffix}.png")));
            }
        }
    }
}

/// Report a Problem and the report after a crash, in every built-in theme
/// (by hand: `-- --ignored`).
#[test]
#[ignore]
fn report_window() {
    let dir = out_dir().join("report");
    let _ = std::fs::create_dir_all(&dir);
    for th in Theme::builtins() {
        for crash in [true, false] {
            let mut st = State::new();
            st.engine = None;
            st.theme = th.clone();
            st.report = crate::crash::for_picture(crash);
            let ctx = egui::Context::default();
            th.apply(&ctx);
            fixed_fonts(&ctx);
            ctx.style_mut(|s| s.animation_time = 0.0);
            let mut textures = Textures::default();
            let mut out = None;
            for _ in 0..4 {
                let o = ui_frame(&ctx, vec2(540.0, 580.0), |ctx| {
                    crate::widgets::set_theme(ctx, &th);
                    crate::crash::show(ctx, &mut st);
                });
                textures.set(&o.textures_delta);
                out = Some(o);
            }
            let o = out.unwrap();
            let painted = paint(&ctx, o.shapes, o.pixels_per_point, &textures, [540, 580], &th);
            let file: String = th.name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
            save_png(&painted.image, &dir.join(format!("{file}{}.png", if crash { "-crash" } else { "" })));
        }
    }
}

/// Closing with a demix queue running, over a stereo take being recorded,
/// in every built-in theme (by hand: `-- --ignored`).
#[test]
#[ignore]
fn closing_with_a_queue_and_a_stereo_take() {
    let dir = out_dir().join("closing");
    let _ = std::fs::create_dir_all(&dir);
    let wave = |f: f32| -> Vec<[f32; 2]> {
        (0..900).map(|i| { let v = (i as f32 * f).sin().abs() * 0.8; [-v, v * 0.7] }).collect()
    };
    let (l, r) = (wave(0.01), wave(0.047));
    for th in Theme::builtins() {
        let mut st = State::new();
        st.engine = None;
        st.theme = th.clone();
        let dirs = st.sep_dirs.clone();
        st.separation.queue_for_picture(&dirs);
        let mut flow = crate::quit_flow::QuitFlow::start(&st).unwrap();
        let ctx = egui::Context::default();
        th.apply(&ctx);
        fixed_fonts(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut textures = Textures::default();
        let mut out = None;
        for _ in 0..3 {
            let o = ui_frame(&ctx, vec2(700.0, 420.0), |ctx| {
                crate::widgets::set_theme(ctx, &th);
                egui::CentralPanel::default().show(ctx, |ui| {
                    let area = egui::Rect::from_min_size(egui::pos2(20.0, 20.0), vec2(500.0, 120.0));
                    let p = ui.painter();
                    let pen = egui::Stroke::new(1.0_f32, crate::theme::c(th.wave_centre));
                    let lanes = [vec![l.as_slice()], vec![r.as_slice()]];
                    crate::waveform::draw_live(p, area, (20.0, 620.0), (9.0, 0.01), &lanes, 0.5, pen);
                });
                let _ = crate::quit_flow::run(ctx, &mut st, &mut flow);
            });
            textures.set(&o.textures_delta);
            out = Some(o);
        }
        let o = out.unwrap();
        let painted = paint(&ctx, o.shapes, o.pixels_per_point, &textures, [700, 420], &th);
        let file: String = th.name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        save_png(&painted.image, &dir.join(format!("{file}.png")));
        for t in painted.texts.iter().filter(|t| t.contrast() < MIN_CONTRAST) {
            eprintln!("LOW {} {:.2} {:?}", th.name, t.contrast(), t.text);
        }
    }
}

/// The editor's own spectrum of `AF2_PICTURE_FILE`, and under it what shows
/// while the same sound is recorded (by hand: `-- --ignored`).
#[test]
#[ignore]
fn a_take_beside_its_full_spectrum() {
    use af2_dsp::live_spectrum::LiveSpectrum;
    let Ok(file) = std::env::var("AF2_PICTURE_FILE") else { return };
    let dir = out_dir().join("live-spectrum");
    let _ = std::fs::create_dir_all(&dir);
    let buf = af2_io::decode_file(std::path::Path::new(&file)).unwrap();
    for th in Theme::builtins() {
        let mut st = State::new();
        st.engine = None;
        st.theme = th.clone();
        let takes: Vec<LiveSpectrum> = buf.channels.iter().map(|c| { let mut s = LiveSpectrum::new(buf.rate); s.push(c); s }).collect();
        st.current = Some(st.add_doc("x".into(), None, buf.clone()));
        let v = st.doc().unwrap().view;
        st.spec_split = 0.1;
        let ctx = egui::Context::default();
        th.apply(&ctx);
        fixed_fonts(&ctx);
        let (mut textures, mut caches, mut live, mut out) = (Textures::default(), crate::ui::Caches::default(), None, None);
        for _ in 0..3 {
            let o = ui_frame(&ctx, vec2(1000.0, 800.0), |ctx| {
                crate::widgets::set_theme(ctx, &th);
                egui::TopBottomPanel::top("full").exact_height(430.0).show(ctx, |ui| crate::waveform::editor(ui, &mut st, &mut caches));
                egui::CentralPanel::default().show(ctx, |ui| {
                    let sa = ui.available_rect_before_wrap();
                    crate::waveform::draw_live_spectrum(ui.painter(), &st, &mut live, sa, &v, 0.0, &takes.iter().collect::<Vec<_>>());
                });
            });
            textures.set(&o.textures_delta);
            out = Some(o);
        }
        let o = out.unwrap();
        let painted = paint(&ctx, o.shapes, o.pixels_per_point, &textures, [1000, 800], &th);
        let file: String = th.name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        save_png(&painted.image, &dir.join(format!("{file}.png")));
    }
}

/// The Mix Paste window in every built-in theme (by hand: `-- --ignored`).
#[test]
#[ignore]
fn mix_paste_in_every_theme() {
    let dir = out_dir().join("mix-paste");
    let _ = std::fs::create_dir_all(&dir);
    for th in Theme::builtins() {
        let mut st = State::new();
        st.engine = None;
        st.theme = th.clone();
        st.mode = crate::state::Mode::Waveform;
        st.current = Some(st.add_doc("x".into(), None, af2_core::AudioBuffer::new(48_000, 2, 48_000)));
        st.clipboards[0] = Some(af2_core::AudioBuffer::new(48_000, 2, 110_880));
        crate::mix_paste::open(&mut st);
        let ctx = egui::Context::default();
        th.apply(&ctx);
        fixed_fonts(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let (mut textures, mut out) = (Textures::default(), None);
        for _ in 0..4 {
            let o = ui_frame(&ctx, vec2(520.0, 480.0), |ctx| {
                crate::widgets::set_theme(ctx, &th);
                crate::mix_paste::show(ctx, &mut st);
            });
            textures.set(&o.textures_delta);
            out = Some(o);
        }
        let o = out.unwrap();
        let painted = paint(&ctx, o.shapes, o.pixels_per_point, &textures, [520, 480], &th);
        let file: String = th.name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        save_png(&painted.image, &dir.join(format!("{file}.png")));
    }
}

/// The AI Stems panel in every built-in theme: texts under 3:1 listed,
/// pictures in `<target>/snapshots/stems/` (by hand: `-- --ignored`).
#[test]
#[ignore]
fn stems_panel_contrast() {
    let dir = out_dir().join("stems");
    let _ = std::fs::create_dir_all(&dir);
    let mut report = Vec::new();
    for (th, scene) in Theme::builtins().into_iter().flat_map(|t| ["", "-find", "-queue", "-picking", "-list", "-enhancement", "-bass", "-percussion", "-stereo", "-notes"].map(|s| (t.clone(), s))) {
        let picking = scene == "-picking";
        // (With the stems to pick, a queue under way too.)
        let mut st = State::new();
        st.engine = None;
        if picking {
            st.separation.picking_for_picture();
            let dirs = st.sep_dirs.clone();
            st.separation.queue_for_picture(&dirs);
        }
        match scene {
            "" => st.separation.home_for_picture(""),
            "-find" => st.separation.home_for_picture("guitar"),
            "-queue" => {
                let dirs = st.sep_dirs.clone();
                st.separation.queue_for_picture(&dirs);
                st.separation.home_for_picture("");
            }
            "-list" => {
                st.separation.tab_for_picture("Vocals");
                st.separation.list_open = true;
            }
            "-percussion" => st.separation.tab_for_picture("Percussion"),
            "-enhancement" => st.separation.tab_for_picture("Enhancement"),
            "-bass" => st.separation.tab_for_picture("Bass"),
            "-stereo" => st.separation.tab_for_picture("Stereo"),
            "-notes" => st.separation.notes_for_picture(),
            _ => {}
        }
        st.theme = th.clone();
        let ctx = egui::Context::default();
        th.apply(&ctx);
        fixed_fonts(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let screen = vec2(460.0, 900.0);
        let mut textures = Textures::default();
        let mut out = None;
        for _ in 0..3 {
            let o = ui_frame(&ctx, screen, |ctx| {
                crate::widgets::set_theme(ctx, &th);
                egui::CentralPanel::default().show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| crate::separation::show(ui, &mut st));
                });
            });
            textures.set(&o.textures_delta);
            out = Some(o);
        }
        let o = out.unwrap();
        let painted = paint(&ctx, o.shapes, o.pixels_per_point, &textures, [460, 900], &th);
        let file: String = th.name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        save_png(&painted.image, &dir.join(format!("{file}{}.png", scene)));
        let mut low: Vec<String> = painted
            .texts
            .iter()
            .filter(|t| t.contrast() < MIN_CONTRAST)
            .map(|t| format!("{:.2} {:?}", t.contrast(), t.text))
            .collect();
        low.sort();
        low.dedup();
        report.push(format!("{}{scene} ({} low): {}", th.name, low.len(), low.join(" | ")));
    }
    eprintln!("{}", report.join("\n"));
}

/// The track headers at three widths and several heights in every built-in
/// theme, to look at by hand: `-- --ignored track_header_shots`.
#[test]
#[ignore]
fn track_header_shots() {
    let dir = out_dir().join("headers");
    let _ = std::fs::create_dir_all(&dir);
    for th in Theme::builtins() {
        for width in [170.0f32, 210.0, 320.0] {
            let ctx = egui::Context::default();
            th.apply(&ctx);
            fixed_fonts(&ctx);
            ctx.style_mut(|s| s.animation_time = 0.0);
            let mut st = State::new();
            st.engine = None;
            st.theme = th.clone();
            st.mode = crate::state::Mode::Multitrack;
            st.prefs.header_w = width;
            let a = st.add_doc("under.wav".into(), None, test_audio());
            st.session.tracks.clear();
            use af2_core::TrackKind::{Audio, Bus, Midi};
            for (k, (kind, name, h, pan)) in [
                (Audio, "Lead vocal, doubled", 120.0, 0.91),
                (Audio, "Guitar", 96.0, -0.67),
                (Audio, "Bass", 44.0, 0.0),
                (Midi, "Organ", 120.0, 0.0),
                (Bus, "Reverb bus", 96.0, 0.2),
            ]
            .into_iter()
            .enumerate()
            {
                let id = st.add_track_kind(kind);
                let t = st.session.tracks.iter_mut().find(|t| t.id == id).unwrap();
                t.name = name.into();
                t.height = h;
                t.pan = pan;
                t.volume_db = if k == 3 { 0.0 } else { -2.9 };
                t.mono = k == 1;
                t.monitor = k <= 1;
                t.armed = k == 0;
                t.polarity = k == 1;
                if k == 0 {
                    st.place_doc(a, id, 0.0);
                    st.place_doc(a, id, 1.0);
                }
            }
            st.session.master_mono = width > 300.0;
            st.session.master_pan = -0.2;
            let mut caches = crate::ui::Caches::default();
            let mut textures = Textures::default();
            let mut out = None;
            for _ in 0..3 {
                let o = ui_frame(&ctx, vec2(900.0, 640.0), |ctx| {
                    crate::widgets::set_theme(ctx, &th);
                    egui::CentralPanel::default()
                        .frame(egui::Frame::none())
                        .show(ctx, |u| crate::multitrack::editor(u, &mut st, &mut caches));
                });
                textures.set(&o.textures_delta);
                out = Some(o);
            }
            let o = out.unwrap();
            let ppp = o.pixels_per_point;
            let px = [(900.0 * ppp) as usize, (640.0 * ppp) as usize];
            let painted = paint(&ctx, o.shapes, ppp, &textures, px, &th);
            let cut = image::imageops::crop_imm(&painted.image, 0, 0, ((width + 60.0) * ppp) as u32, px[1] as u32).to_image();
            let file: String = th.name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
            save_png(&cut, &dir.join(format!("{file}-{width}.png")));
            // The Mixer with the same tracks.
            if width > 300.0 {
                let mut out = None;
                for _ in 0..3 {
                    let o = ui_frame(&ctx, vec2(620.0, 300.0), |ctx| {
                        crate::widgets::set_theme(ctx, &th);
                        egui::CentralPanel::default().show(ctx, |u| crate::multitrack::mixer(u, &mut st));
                    });
                    textures.set(&o.textures_delta);
                    out = Some(o);
                }
                let o = out.unwrap();
                let ppp = o.pixels_per_point;
                let painted = paint(&ctx, o.shapes, ppp, &textures, [(620.0 * ppp) as usize, (300.0 * ppp) as usize], &th);
                save_png(&painted.image, &dir.join(format!("{file}-mixer.png")));
            }
        }
    }
}

/// The transport buttons in every built-in theme, with Play and Loop lit,
/// to see how each theme's lit buttons sit behind their icons.
#[test]
#[ignore]
fn transport_buttons() {
    use crate::hud::Icon;
    let dir = out_dir().join("transport");
    let _ = std::fs::create_dir_all(&dir);
    for th in Theme::builtins() {
        let ctx = egui::Context::default();
        th.apply(&ctx);
        fixed_fonts(&ctx);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut textures = Textures::default();
        let mut out = None;
        for _ in 0..2 {
            let o = ui_frame(&ctx, vec2(330.0, 44.0), |ctx| {
                crate::widgets::set_theme(ctx, &th);
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        for (icon, on) in [
                            (Icon::Stop, false),
                            (Icon::Play, true),
                            (Icon::Pause, false),
                            (Icon::ToStart, false),
                            (Icon::Rewind, false),
                            (Icon::FastForward, false),
                            (Icon::ToEnd, false),
                            (Icon::Record, false),
                            (Icon::Loop, true),
                        ] {
                            crate::hud::transport_button(ui, icon, "", on, th.accent, &th);
                        }
                    });
                });
            });
            textures.set(&o.textures_delta);
            out = Some(o);
        }
        let o = out.unwrap();
        let painted = paint(&ctx, o.shapes, o.pixels_per_point, &textures, [330, 44], &th);
        let file: String = th.name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        save_png(&painted.image, &dir.join(format!("{file}.png")));
    }
}

/// The Volume Curve on the waveform with its window, the Center Channel
/// Extractor with sound on its stage, a repair's window, the rack's bins
/// and the file-in-use window, to look at by hand: `-- --ignored
/// editor_window_shots`, in `<target>/snapshots/windows/`.
#[test]
#[ignore]
fn editor_window_shots() {
    let dir = out_dir().join("windows");
    let _ = std::fs::create_dir_all(&dir);
    for th in [Theme::analog(), Theme::zero_point(), Theme::synth_sunset(), Theme::default()] {
        for scene in ["envelope", "center", "center-wide", "center-surround", "repair", "rack", "in-use"] {
            let mut st = State::new();
            st.engine = None;
            st.theme = th.clone();
            let audio = if scene.starts_with("center") { placed_audio() } else { test_audio() };
            let id = st.add_doc("A song with quite a long name, take 2 (remastered).wav".into(), None, audio);
            st.current = Some(id);
            st.mode = crate::state::Mode::Waveform;
            match scene {
                "envelope" => {
                    st.effect = af2_dsp::Effect::GainEnvelope;
                    st.effect_values.insert(st.effect, vec![1.0, 0.0, -30.0, 0.2, 0.0, 0.55, -9.0, 1.0, 4.0]);
                    st.effect_dialog = true;
                }
                "center" | "center-wide" | "center-surround" => {
                    let id = af2_fx::effects::center::ID;
                    crate::rack::open_from_menu(&mut st, id);
                    let set: &[(&str, f64)] = match scene {
                        "center-wide" => &[("amp_disc", 8.0), ("phase_disc", 40.0), ("bleed", 5.0), ("extract", 4.0), ("pan", -45.0)],
                        "center-surround" => &[("extract", 3.0), ("phase_disc", 30.0)],
                        _ => &[],
                    };
                    let set: Vec<_> = set.iter().map(|(k, v)| (k.to_string(), *v)).collect();
                    st.menu_fx[0].values = crate::fx_windows::values_for(id, &set);
                }
                "repair" => {
                    st.diag.kind = crate::diagnostics::Kind::Dropouts;
                    st.diag.window = true;
                }
                "rack" => {
                    for e in ["af.limiter", af2_fx::effects::center::ID] {
                        let slot = crate::rack::slot_as_used(&st, e);
                        st.file_chain.push(slot);
                    }
                }
                _ => {
                    st.session.tracks.clear();
                    let t = st.add_track_kind(af2_core::TrackKind::Audio);
                    st.place_doc(id, t, 0.0);
                    crate::files_panel::close_files(&mut st, vec![id]);
                }
            }
            let ctx = egui::Context::default();
            th.apply(&ctx);
            fixed_fonts(&ctx);
            ctx.style_mut(|s| s.animation_time = 0.0);
            let screen = vec2(900.0, 640.0);
            let mut textures = Textures::default();
            let mut caches = crate::ui::Caches::default();
            let mut out = None;
            for _ in 0..4 {
                let o = ui_frame(&ctx, screen, |ctx| {
                    crate::widgets::set_theme(ctx, &th);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if scene == "rack" {
                            crate::rack::panel(ui, &mut st);
                        } else {
                            crate::waveform::editor(ui, &mut st, &mut caches);
                        }
                    });
                    crate::ui::effect_dialog(ctx, &mut st);
                    crate::rack::windows(ctx, &mut st);
                    crate::diagnostics::show_window(ctx, &mut st);
                    crate::files_panel::in_use_window(ctx, &mut st);
                });
                textures.set(&o.textures_delta);
                out = Some(o);
            }
            let o = out.unwrap();
            let painted = paint(&ctx, o.shapes, o.pixels_per_point, &textures, [900, 640], &th);
            let k: String = th.name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
            save_png(&painted.image, &dir.join(format!("{scene}-{k}.png")));
        }
    }
}

/// The oscilloscope in the Visualizer's tab, to look at by hand:
/// `-- --ignored oscilloscope_shot`, in `<target>/snapshots/scope/`.
#[test]
#[ignore]
fn oscilloscope_shot() {
    use crate::oscilloscope::{ScopePrefs, Show};
    let dir = out_dir().join("scope");
    let _ = std::fs::create_dir_all(&dir);
    let rate = 48_000u32;
    let tone = |hz: f32, i: usize| (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin();
    let l: Vec<f32> = (0..96_000).map(|i| 0.55 * tone(220.0, i) + 0.2 * tone(660.0, i)).collect();
    let r: Vec<f32> = (0..96_000).map(|i| 0.35 * tone(330.0, i + 40)).collect();
    let mut buf = test_audio();
    buf.rate = rate;
    buf.channels = vec![l.into(), r.into()];
    let shows = [
        ("split", Show::Split, 6, vec2(620.0, 400.0)),
        ("overlaid", Show::Overlaid, 5, vec2(620.0, 400.0)),
        ("wide-time", Show::MidSide, 10, vec2(620.0, 400.0)),
        ("close", Show::Mono, 0, vec2(620.0, 400.0)),
        ("xy", Show::Xy, 6, vec2(420.0, 460.0)),
        ("narrow", Show::Split, 6, vec2(300.0, 330.0)),
    ];
    for th in Theme::builtins() {
        for (name, show, time, size) in shows {
            if name != "split" && th.name != Theme::analog().name {
                continue;
            }
            let mut st = State::new();
            st.engine = None;
            st.theme = th.clone();
            let id = st.add_doc("Tones.wav".into(), None, buf.clone());
            st.current = Some(id);
            st.set_cursor(1.0);
            st.viz.prefs = Default::default();
            st.viz.prefs.scope_on = true;
            st.viz.prefs.scope = ScopePrefs { show, time, ..Default::default() };
            let ctx = egui::Context::default();
            th.apply(&ctx);
            fixed_fonts(&ctx);
            ctx.style_mut(|s| s.animation_time = 0.0);
            let mut textures = Textures::default();
            let mut out = None;
            for _ in 0..12 {
                let o = ui_frame(&ctx, size, |ctx| {
                    crate::widgets::set_theme(ctx, &th);
                    egui::CentralPanel::default().show(ctx, |ui| crate::visualizer::show(ui, &mut st));
                });
                textures.set(&o.textures_delta);
                out = Some(o);
                std::thread::sleep(std::time::Duration::from_millis(36));
            }
            let o = out.unwrap();
            let painted = paint(&ctx, o.shapes, o.pixels_per_point, &textures, [size.x as usize, size.y as usize], &th);
            let file: String = th.name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
            save_png(&painted.image, &dir.join(format!("{name}-{file}.png")));
        }
    }
}

/// While stopped, the oscilloscope draws until its glow settles and then
/// asks for no more pictures; the scopes share one stretch of audio, each
/// getting the frames just before the playhead.
#[test]
fn a_stopped_oscilloscope_rests() {
    let mut st = State::new();
    st.engine = None;
    let mut buf = test_audio();
    for i in 0..buf.frames() {
        buf.channels[0][i] = i as f32 * 1e-6;
    }
    let id = st.add_doc("Ramp.wav".into(), None, buf);
    st.current = Some(id);
    st.set_cursor(1.0);
    let first = st.scope_frames(100).0;
    assert_eq!(st.scope_frames(5000).0.len(), 5000);
    let again = st.scope_frames(100).0;
    assert_eq!(first, again);
    assert!((again[99][0] - 47_999.0 * 1e-6).abs() < 1e-6, "{:?}", again[99]);
    st.set_cursor(0.0);
    assert_eq!(st.scope_frames(100).0[0][0], 0.0);

    st.viz.prefs = Default::default();
    st.viz.prefs.scope_on = true;
    st.set_cursor(1.0);
    let th = st.theme.clone();
    let ctx = egui::Context::default();
    th.apply(&ctx);
    let mut rests = false;
    for _ in 0..60 {
        let o = ui_frame(&ctx, vec2(400.0, 300.0), |ctx| {
            crate::widgets::set_theme(ctx, &th);
            egui::CentralPanel::default().show(ctx, |ui| crate::visualizer::show(ui, &mut st));
        });
        let wait = o.viewport_output.values().map(|v| v.repaint_delay).min();
        rests = wait.is_none_or(|w| w > std::time::Duration::from_secs(60));
        if rests {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(36));
    }
    assert!(rests, "still asking for pictures");
}

/// Pictures of a long edit's progress panel in every theme, into
/// `AF2_EDIT_SHOTS`; its text must be readable in each.
#[test]
#[ignore]
fn edit_progress_shots() {
    let dir = PathBuf::from(std::env::var("AF2_EDIT_SHOTS").expect("AF2_EDIT_SHOTS"));
    for theme in crate::theme::Theme::builtins() {
        let name = theme.name.clone();
        let mut s = Shooter::new(Scene::Waveform, &Look { key: "", theme, phase: "day" });
        let _hold = crate::edit_job::demo(&mut s.app.st);
        let p = s.shoot();
        for t in p.texts.iter().filter(|t| t.text.contains("Noise Reduction") || t.text == "37%" || t.text == "Cancel") {
            eprintln!("{name:<24} {:<28} {:.1}", t.text, t.contrast());
        }
        let (w, h) = p.image.dimensions();
        let part = image::imageops::crop_imm(&p.image, w / 4, h * 3 / 4, w / 2, h / 4).to_image();
        save_png(&part, &dir.join(format!("{}.png", name.replace(['/', '\''], ""))));
    }
}

/// Pictures of Sync Recordings, at work and with its result, in every
/// theme, into `AF2_SYNC_SHOTS`; its text must be readable in each.
#[test]
#[ignore]
fn sync_recordings_shots() {
    let dir = PathBuf::from(std::env::var("AF2_SYNC_SHOTS").expect("AF2_SYNC_SHOTS"));
    for theme in crate::theme::Theme::builtins() {
        let name = theme.name.clone();
        for (done, scene) in [(false, Scene::Waveform), (true, Scene::Multitrack)] {
            let mut s = Shooter::new(scene, &Look { key: "", theme: theme.clone(), phase: "day" });
            let _hold = crate::sync_recordings::demo(&mut s.app.st, done);
            let p = s.shoot();
            for t in p.texts.iter().filter(|t| t.contrast() < 3.0) {
                eprintln!("{name:<24} {done} {:<40} {:.1}", t.text, t.contrast());
            }
            let file = format!("{} {}.png", name.replace(['/', '\''], ""), if done { "done" } else { "busy" });
            save_png(&p.image, &dir.join(file));
        }
    }
}

/// The Noise and Hiss Reducers at work, and Diagnostics' lists of notches
/// and dropouts, on the file `AF2_PICTURE_FILE` (by hand: `-- --ignored`).
/// `AF2_PICTURE_KIND=notches` lists those instead.
#[test]
#[ignore]
fn restoration_pictures() {
    use af2_fx::effects::restore;
    let dir = out_dir().join("restoration");
    let _ = std::fs::create_dir_all(&dir);
    let Some(file) = std::env::var_os("AF2_PICTURE_FILE") else { return };
    let buf = af2_io::decode_file(std::path::Path::new(&file)).unwrap();
    let buf = buf.slice(af2_core::Range::new(0, buf.frames().min(buf.rate as usize * 180)));
    crate::fx::register();
    let print: Vec<_> = buf.channels.iter().take(2).map(|c| af2_dsp::noise::estimate(c, buf.rate)).collect();
    let data = restore::profile_json(&print);
    for th in Theme::builtins() {
        let name: String = th.name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        for (k, id) in [restore::NOISE, restore::HISS].into_iter().enumerate() {
            let mut st = State::new();
            st.engine = None;
            st.theme = th.clone();
            st.session = af2_core::Session::new("t", buf.rate, 0);
            st.mode = Mode::Multitrack;
            st.add_track_kind(af2_core::TrackKind::Audio);
            let mut slot = crate::rack::new_slot(id);
            let keys: Vec<&str> = af2_fx::info(id).unwrap().params.iter().map(|p| p.key).collect();
            slot.data = Some(data.clone());
            for (key, v) in [("profile", 1.0), ("meter", 1.0)] {
                slot.values[keys.iter().position(|k| *k == key).unwrap()] = v;
            }
            let pairs: Vec<(String, f64)> = keys.iter().zip(&slot.values).map(|(k, v)| (k.to_string(), f64::from(*v))).collect();
            let p = af2_fx::params_from(id, &pairs).unwrap();
            let mut fx = af2_fx::build_with(id, buf.rate, &p, Some(&data), None).unwrap();
            let end = (buf.rate as usize * 30).min(buf.frames());
            let mut x: Vec<f32> = (end.saturating_sub(buf.rate as usize)..end)
                .flat_map(|i| [buf.channels[0][i], buf.channels[buf.num_channels().min(2) - 1][i]])
                .collect();
            fx.process(&mut x);
            st.session.tracks[0].chain.push(slot);
            st.fx_windows.push((0, 0));
            shoot(&th, vec2(620.0, 660.0), &dir.join(format!("{}-{name}.png", ["noise", "hiss"][k])), |ctx| {
                crate::rack::windows(ctx, &mut st);
            });
        }
        let mut st = State::new();
        st.engine = None;
        st.theme = th.clone();
        let id = st.add_doc("Take 1".into(), None, buf.clone());
        st.current = Some(id);
        crate::diagnostics::for_picture(&mut st, std::env::var("AF2_PICTURE_KIND").is_ok_and(|v| v == "notches"));
        shoot(&th, vec2(420.0, 460.0), &dir.join(format!("diagnostics-{name}.png")), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| crate::diagnostics::panel(ui, &mut st));
        });
    }
}

/// A 3D session with a 5.1 track, a mixed one and a 3D Bus: the 3D Space
/// panel, the headers, the Mixer and the clip's channels, into
/// `snapshots/surround` (by hand: `-- --ignored surround_shots`).
#[test]
#[ignore]
fn surround_shots() {
    use af2_core::space::SpaceLayout;
    let dir = out_dir().join("surround");
    let _ = std::fs::create_dir_all(&dir);
    for th in Theme::builtins() {
        let name: String = th.name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let mut st = State::new();
        st.engine = None;
        st.theme = th.clone();
        st.mode = Mode::Multitrack;
        st.prefs.header_w = 300.0;
        st.session = af2_core::Session::new("s", 48_000, 0);
        let wide = |n| {
            let a = test_audio();
            af2_core::AudioBuffer {
                rate: a.rate,
                channels: (0..n).map(|k| a.channels[k % a.channels.len()].clone()).collect(),
            }
        };
        let film = st.add_doc("film mix.wav".into(), None, wide(6));
        let two = st.add_doc("two.wav".into(), None, wide(2));
        let track = |st: &mut State, n: &str, kind| {
            let id = st.add_track_kind(kind);
            let t = st.session.track_mut(id).unwrap();
            t.name = n.into();
            t.height = 96.0;
            id
        };
        let a = track(&mut st, "Film mix", af2_core::TrackKind::Audio);
        let b = track(&mut st, "Atmosphere", af2_core::TrackKind::Audio);
        let d = track(&mut st, "Guitar", af2_core::TrackKind::Audio);
        let bus = track(&mut st, "Room reverb", af2_core::TrackKind::Bus);
        st.place_doc(film, a, 0.0);
        // 3D off: the offer and the panel's line about the clip.
        shoot(&th, vec2(620.0, 260.0), &dir.join(format!("off-{name}.png")), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| crate::space::panel(ui, &mut st, &mut None));
        });
        st.session.space = Some(SpaceLayout::Surround51);
        st.place_doc(film, b, 0.0);
        st.place_doc(two, b, 2.0);
        st.place_doc(two, d, 0.0);
        st.session.track_mut(d).unwrap().pos.x = -0.5;
        st.session.track_mut(bus).unwrap().spatial.room = true;
        st.session.track_mut(a).unwrap().output = Some(bus);
        for (k, id) in [("speakers", a), ("both", b), ("bus", bus)] {
            st.selected_track = Some(id);
            shoot(&th, vec2(620.0, 520.0), &dir.join(format!("panel-{k}-{name}.png")), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| crate::space::panel(ui, &mut st, &mut None));
            });
        }
        let mut caches = crate::ui::Caches::default();
        shoot(&th, vec2(900.0, 560.0), &dir.join(format!("tracks-{name}.png")), |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |ui| crate::multitrack::editor(ui, &mut st, &mut caches));
        });
        shoot(&th, vec2(560.0, 320.0), &dir.join(format!("mixer-{name}.png")), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| crate::multitrack::mixer(ui, &mut st));
        });
        shoot(&th, vec2(300.0, 560.0), &dir.join(format!("menus-{name}.png")), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::lane_menu::add_track_items(ui, &mut st, crate::lane_menu::Place::End);
                ui.separator();
                crate::lane_menu::mixdown_items(ui, &mut st);
            });
        });
        crate::export::open_mixdown(&mut st);
        st.export.mix = Some(Default::default());
        shoot(&th, vec2(760.0, 620.0), &dir.join(format!("export-{name}.png")), |ctx| {
            crate::export::show(ctx, &mut st);
        });
        st.export = Default::default();
        st.selected_clip = Some(st.session.tracks[0].clips[0].id);
        shoot(&th, vec2(420.0, 420.0), &dir.join(format!("channels-{name}.png")), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let (mut drag, mut done) = (false, false);
                let p = &mut st.session.tracks[0].clips[0].props;
                let space = Some(SpaceLayout::Surround51);
                crate::surround::clip_controls(ui, &th, p, 6, space, None, &mut drag, &mut done);
            });
        });
    }
}

/// A 5.1 file put in a session with 3D Space off: the offer in the status
/// bar, into `snapshots/surround`.
#[test]
#[ignore]
fn surround_offer_shots() {
    let dir = out_dir().join("surround");
    let _ = std::fs::create_dir_all(&dir);
    for theme in Theme::builtins() {
        let name: String = theme.name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let mut s = Shooter::new(Scene::Multitrack, &Look { key: "", theme, phase: "day" });
        let a = test_audio();
        let six = af2_core::AudioBuffer {
            rate: a.rate,
            channels: (0..6).map(|_| a.channels[0].clone()).collect(),
        };
        let d = s.app.st.add_doc("film mix.wav".into(), None, six);
        s.app.st.mode = Mode::Multitrack;
        let t = s.app.st.add_track_kind(af2_core::TrackKind::Audio);
        s.app.st.place_doc(d, t, 0.0);
        let p = s.shoot();
        save_png(&p.image, &dir.join(format!("offer-{name}.png")));
    }
}

/// Draws a few frames of `add` and saves the last as a picture.
fn shoot(th: &Theme, size: egui::Vec2, to: &std::path::Path, mut add: impl FnMut(&egui::Context)) {
    let ctx = egui::Context::default();
    th.apply(&ctx);
    fixed_fonts(&ctx);
    ctx.style_mut(|s| s.animation_time = 0.0);
    let mut textures = Textures::default();
    let mut out = None;
    for _ in 0..6 {
        let o = ui_frame(&ctx, size, |ctx| {
            crate::widgets::set_theme(ctx, th);
            add(ctx);
        });
        textures.set(&o.textures_delta);
        out = Some(o);
    }
    let o = out.unwrap();
    let px = [size.x as usize, size.y as usize];
    save_png(&paint(&ctx, o.shapes, o.pixels_per_point, &textures, px, th).image, to);
}
