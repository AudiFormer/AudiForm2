// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) The Audiform2 contributors.

//! A plug-in's own panel: the [`Editor`] trait, the [`Canvas`] it draws
//! on, the [`Input`] it reacts to and the [`Params`] it reads and moves.
//!
//! Nothing of a GUI library crosses into the plug-in. Each frame the
//! editor records a compact display list (rectangles, gradients, meshes,
//! lines, circles, arcs, text, images, clipping) in its own *design
//! space* (say 600 x 220 units); AudiForm 2 scales that to its window,
//! keeping the aspect ratio, and draws it with its own renderer and
//! fonts. The names follow egui's (`Color32`, `Pos2`, `Rect`, `Rounding`,
//! `Stroke`, `Align2`, `FontId`, `Mesh`, and `Canvas` has most of
//! `Painter`'s calls), so a panel drawn with egui ports almost line by
//! line; see `docs/native-plugins.md`.
//!
//! ```
//! use af2_plugin::editor::*;
//!
//! struct Face;
//!
//! impl Editor for Face {
//!     fn size(&self) -> (f32, f32) {
//!         (200.0, 100.0)
//!     }
//!
//!     fn draw(&mut self, c: &mut Canvas, input: &Input, params: &mut Params<'_>) {
//!         let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 100.0));
//!         c.vgradient(r, Color32::from_rgb(60, 60, 60), Color32::from_rgb(30, 30, 30));
//!         let knob = Rect::from_center_size(pos2(100.0, 50.0), vec2(40.0, 40.0));
//!         controls::knob(input, params, 0, knob, 0.01);
//!         let n = params.normalized(0);
//!         c.circle_filled(knob.center(), 18.0, Color32::from_rgb(200, 200, 200));
//!         let a = std::f32::consts::PI * (0.75 + 1.5 * n);
//!         c.line_segment(
//!             [knob.center(), knob.center() + vec2(a.cos(), a.sin()) * 16.0],
//!             Stroke::new(2.0, Color32::BLACK),
//!         );
//!         c.text(pos2(100.0, 90.0), Align2::CENTER_CENTER, &params.text(0),
//!             FontId::proportional(9.0), Color32::WHITE);
//!     }
//! }
//! ```
//!
//! ## Threads
//!
//! [`crate::Plugin::editor`] is called once on the interface thread (the
//! audio thread is kept out of the instance meanwhile, so keep it quick);
//! from then on the editor is an object of its own, drawn on the
//! interface thread while the instance plays on the audio thread. To
//! show what the audio side does (a meter, a gain reduction), share an
//! `Arc` of atomics between the two: the plug-in stores, the editor
//! loads. Parameters never go that way: the editor reads them from
//! [`Params`] and moves them through it, and the change reaches
//! `process` as an event like any other.
//!
//! ## The display list's encoding
//!
//! Little-endian. Each command is a header (`op: u16`, `reserved: u16`,
//! `len: u32`) and `len` bytes of payload; a host skips ops it does not
//! know. Colours are `[r, g, b, a]` bytes, premultiplied as egui's
//! `Color32`. See [`Command`] for every op's payload.

use crate::abi::{self, EditEvent};
use crate::param::Param;

// ------------------------------------------------------------ geometry

/// A point in the design space.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pos2 {
    pub x: f32,
    pub y: f32,
}

/// A distance or direction in the design space.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

pub const fn pos2(x: f32, y: f32) -> Pos2 {
    Pos2 { x, y }
}

pub const fn vec2(x: f32, y: f32) -> Vec2 {
    Vec2 { x, y }
}

impl Pos2 {
    pub const ZERO: Pos2 = pos2(0.0, 0.0);

    pub fn new(x: f32, y: f32) -> Pos2 {
        pos2(x, y)
    }

    pub fn to_vec2(self) -> Vec2 {
        vec2(self.x, self.y)
    }

    pub fn distance(self, o: Pos2) -> f32 {
        (self - o).length()
    }
}

impl Vec2 {
    pub const ZERO: Vec2 = vec2(0.0, 0.0);

    pub fn new(x: f32, y: f32) -> Vec2 {
        vec2(x, y)
    }

    pub fn splat(v: f32) -> Vec2 {
        vec2(v, v)
    }

    pub fn length(self) -> f32 {
        self.x.hypot(self.y)
    }

    /// The unit vector at `angle` radians (0 points right, positive turns
    /// clockwise on screen, as y grows downwards).
    pub fn angled(angle: f32) -> Vec2 {
        vec2(angle.cos(), angle.sin())
    }
}

macro_rules! ops {
    ($($tr:ident $f:ident: $a:ty, $b:ty => $o:ty, $ctor:ident;)*) => {$(
        impl std::ops::$tr<$b> for $a {
            type Output = $o;
            fn $f(self, b: $b) -> $o {
                $ctor(std::ops::$tr::$f(self.x, b.x), std::ops::$tr::$f(self.y, b.y))
            }
        }
    )*};
}
ops! {
    Add add: Pos2, Vec2 => Pos2, pos2;
    Sub sub: Pos2, Vec2 => Pos2, pos2;
    Sub sub: Pos2, Pos2 => Vec2, vec2;
    Add add: Vec2, Vec2 => Vec2, vec2;
    Sub sub: Vec2, Vec2 => Vec2, vec2;
    Mul mul: Vec2, Vec2 => Vec2, vec2;
}

impl std::ops::Mul<f32> for Vec2 {
    type Output = Vec2;
    fn mul(self, k: f32) -> Vec2 {
        vec2(self.x * k, self.y * k)
    }
}

impl std::ops::Mul<Vec2> for f32 {
    type Output = Vec2;
    fn mul(self, v: Vec2) -> Vec2 {
        v * self
    }
}

impl std::ops::Div<f32> for Vec2 {
    type Output = Vec2;
    fn div(self, k: f32) -> Vec2 {
        vec2(self.x / k, self.y / k)
    }
}

impl std::ops::Neg for Vec2 {
    type Output = Vec2;
    fn neg(self) -> Vec2 {
        vec2(-self.x, -self.y)
    }
}

impl std::ops::AddAssign<Vec2> for Pos2 {
    fn add_assign(&mut self, v: Vec2) {
        *self = *self + v;
    }
}

impl std::ops::AddAssign<Vec2> for Vec2 {
    fn add_assign(&mut self, v: Vec2) {
        *self = *self + v;
    }
}

/// A rectangle in the design space.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub min: Pos2,
    pub max: Pos2,
}

impl Rect {
    pub const ZERO: Rect = Rect {
        min: Pos2::ZERO,
        max: Pos2::ZERO,
    };

    pub fn from_min_max(min: Pos2, max: Pos2) -> Rect {
        Rect { min, max }
    }

    pub fn from_min_size(min: Pos2, size: Vec2) -> Rect {
        Rect {
            min,
            max: min + size,
        }
    }

    pub fn from_center_size(center: Pos2, size: Vec2) -> Rect {
        Rect {
            min: center - size * 0.5,
            max: center + size * 0.5,
        }
    }

    /// From the corners' coordinates.
    pub fn from_xyxy(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
    }

    pub fn width(&self) -> f32 {
        self.max.x - self.min.x
    }

    pub fn height(&self) -> f32 {
        self.max.y - self.min.y
    }

    pub fn size(&self) -> Vec2 {
        self.max - self.min
    }

    pub fn center(&self) -> Pos2 {
        pos2((self.min.x + self.max.x) * 0.5, (self.min.y + self.max.y) * 0.5)
    }

    pub fn left(&self) -> f32 {
        self.min.x
    }

    pub fn right(&self) -> f32 {
        self.max.x
    }

    pub fn top(&self) -> f32 {
        self.min.y
    }

    pub fn bottom(&self) -> f32 {
        self.max.y
    }

    pub fn left_top(&self) -> Pos2 {
        self.min
    }

    pub fn right_top(&self) -> Pos2 {
        pos2(self.max.x, self.min.y)
    }

    pub fn left_bottom(&self) -> Pos2 {
        pos2(self.min.x, self.max.y)
    }

    pub fn right_bottom(&self) -> Pos2 {
        self.max
    }

    pub fn center_top(&self) -> Pos2 {
        pos2(self.center().x, self.min.y)
    }

    pub fn center_bottom(&self) -> Pos2 {
        pos2(self.center().x, self.max.y)
    }

    pub fn left_center(&self) -> Pos2 {
        pos2(self.min.x, self.center().y)
    }

    pub fn right_center(&self) -> Pos2 {
        pos2(self.max.x, self.center().y)
    }

    pub fn contains(&self, p: Pos2) -> bool {
        p.x >= self.min.x && p.x <= self.max.x && p.y >= self.min.y && p.y <= self.max.y
    }

    pub fn expand(&self, by: f32) -> Rect {
        Rect::from_min_max(self.min - Vec2::splat(by), self.max + Vec2::splat(by))
    }

    pub fn shrink(&self, by: f32) -> Rect {
        self.expand(-by)
    }

    pub fn translate(&self, by: Vec2) -> Rect {
        Rect::from_min_max(self.min + by, self.max + by)
    }

    pub fn intersect(&self, o: Rect) -> Rect {
        Rect::from_min_max(
            pos2(self.min.x.max(o.min.x), self.min.y.max(o.min.y)),
            pos2(self.max.x.min(o.max.x), self.max.y.min(o.max.y)),
        )
    }
}

/// Corner radii (north-west, north-east, south-west, south-east).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rounding {
    pub nw: f32,
    pub ne: f32,
    pub sw: f32,
    pub se: f32,
}

impl Rounding {
    pub const ZERO: Rounding = Rounding {
        nw: 0.0,
        ne: 0.0,
        sw: 0.0,
        se: 0.0,
    };

    pub const fn same(r: f32) -> Rounding {
        Rounding {
            nw: r,
            ne: r,
            sw: r,
            se: r,
        }
    }
}

impl From<f32> for Rounding {
    fn from(r: f32) -> Rounding {
        Rounding::same(r)
    }
}

/// A colour: `[r, g, b, a]`, premultiplied by alpha, in gamma space (as
/// egui's `Color32`, so its constants and arithmetic carry over).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Color32(pub [u8; 4]);

fn lin_from_gamma(v: u8) -> f32 {
    let x = v as f32 / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

fn gamma_from_lin(x: f32) -> u8 {
    let x = x.clamp(0.0, 1.0);
    let g = if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (g * 255.0 + 0.5) as u8
}

impl Color32 {
    pub const TRANSPARENT: Color32 = Color32([0, 0, 0, 0]);
    pub const BLACK: Color32 = Color32([0, 0, 0, 255]);
    pub const WHITE: Color32 = Color32([255, 255, 255, 255]);
    pub const GRAY: Color32 = Color32([160, 160, 160, 255]);
    pub const DARK_GRAY: Color32 = Color32([96, 96, 96, 255]);
    pub const LIGHT_GRAY: Color32 = Color32([220, 220, 220, 255]);
    pub const RED: Color32 = Color32([255, 0, 0, 255]);
    pub const GREEN: Color32 = Color32([0, 255, 0, 255]);
    pub const YELLOW: Color32 = Color32([255, 255, 0, 255]);

    pub const fn from_rgb(r: u8, g: u8, b: u8) -> Color32 {
        Color32([r, g, b, 255])
    }

    pub const fn from_gray(l: u8) -> Color32 {
        Color32([l, l, l, 255])
    }

    pub const fn from_rgba_premultiplied(r: u8, g: u8, b: u8, a: u8) -> Color32 {
        Color32([r, g, b, a])
    }

    /// From straight (not premultiplied) alpha, premultiplied in linear
    /// space exactly as egui does.
    pub fn from_rgba_unmultiplied(r: u8, g: u8, b: u8, a: u8) -> Color32 {
        match a {
            0 => Color32::TRANSPARENT,
            255 => Color32::from_rgb(r, g, b),
            a => {
                let k = a as f32 / 255.0;
                let f = |v: u8| gamma_from_lin(lin_from_gamma(v) * k);
                Color32([f(r), f(g), f(b), a])
            }
        }
    }

    pub const fn from_black_alpha(a: u8) -> Color32 {
        Color32([0, 0, 0, a])
    }

    /// White at `a`, as egui makes it.
    pub fn from_white_alpha(a: u8) -> Color32 {
        let l = gamma_from_lin(a as f32 / 255.0);
        Color32([l, l, l, a])
    }

    pub const fn r(&self) -> u8 {
        self.0[0]
    }

    pub const fn g(&self) -> u8 {
        self.0[1]
    }

    pub const fn b(&self) -> u8 {
        self.0[2]
    }

    pub const fn a(&self) -> u8 {
        self.0[3]
    }

    /// All four channels times `factor` (half as opaque at 0.5), as egui.
    pub fn gamma_multiply(self, factor: f32) -> Color32 {
        let f = |v: u8| (v as f32 * factor.max(0.0) + 0.5).min(255.0) as u8;
        Color32([f(self.0[0]), f(self.0[1]), f(self.0[2]), f(self.0[3])])
    }

    pub const fn to_array(self) -> [u8; 4] {
        self.0
    }

    fn from_bits(b: u32) -> Color32 {
        Color32(b.to_le_bytes())
    }
}

/// A line's width and colour.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stroke {
    pub width: f32,
    pub color: Color32,
}

impl Stroke {
    pub const NONE: Stroke = Stroke {
        width: 0.0,
        color: Color32::TRANSPARENT,
    };

    pub fn new(width: f32, color: Color32) -> Stroke {
        Stroke { width, color }
    }
}

/// Where a text sits against its anchor point: `[horizontal, vertical]`,
/// each 0 (left / top), 1 (centre) or 2 (right / bottom).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Align2(pub [u8; 2]);

impl Align2 {
    pub const LEFT_TOP: Align2 = Align2([0, 0]);
    pub const CENTER_TOP: Align2 = Align2([1, 0]);
    pub const RIGHT_TOP: Align2 = Align2([2, 0]);
    pub const LEFT_CENTER: Align2 = Align2([0, 1]);
    pub const CENTER_CENTER: Align2 = Align2([1, 1]);
    pub const RIGHT_CENTER: Align2 = Align2([2, 1]);
    pub const LEFT_BOTTOM: Align2 = Align2([0, 2]);
    pub const CENTER_BOTTOM: Align2 = Align2([1, 2]);
    pub const RIGHT_BOTTOM: Align2 = Align2([2, 2]);
}

/// Proportional or monospace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FontFamily {
    #[default]
    Proportional,
    Monospace,
}

/// A text's size (design units) and family; AudiForm 2 draws it with its
/// own fonts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontId {
    pub size: f32,
    pub family: FontFamily,
}

impl FontId {
    pub const fn new(size: f32, family: FontFamily) -> FontId {
        FontId { size, family }
    }

    pub const fn proportional(size: f32) -> FontId {
        FontId::new(size, FontFamily::Proportional)
    }

    pub const fn monospace(size: f32) -> FontId {
        FontId::new(size, FontFamily::Monospace)
    }
}

/// A corner of a [`Mesh`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vertex {
    pub pos: Pos2,
    pub color: Color32,
}

/// Triangles with a colour per corner (blended across each triangle).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub vertices: Vec<Vertex>,
    /// Three per triangle, into `vertices`.
    pub indices: Vec<u32>,
}

impl Mesh {
    pub fn colored_vertex(&mut self, pos: Pos2, color: Color32) {
        self.vertices.push(Vertex { pos, color });
    }

    pub fn add_triangle(&mut self, a: u32, b: u32, c: u32) {
        self.indices.extend_from_slice(&[a, b, c]);
    }

    pub fn clear(&mut self) {
        self.vertices.clear();
        self.indices.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }
}

/// The pointer's shape over the editor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Default,
    PointingHand,
    Grab,
    Grabbing,
    ResizeVertical,
    ResizeHorizontal,
    Text,
    Crosshair,
}

impl Cursor {
    fn code(self) -> u32 {
        self as u32
    }

    fn from_code(c: u32) -> Cursor {
        match c {
            1 => Cursor::PointingHand,
            2 => Cursor::Grab,
            3 => Cursor::Grabbing,
            4 => Cursor::ResizeVertical,
            5 => Cursor::ResizeHorizontal,
            6 => Cursor::Text,
            7 => Cursor::Crosshair,
            _ => Cursor::Default,
        }
    }
}

// ------------------------------------------------------------ ops

/// Display-list op codes (see [`Command`] for each payload).
pub mod op {
    pub const RECT_FILL: u16 = 1;
    pub const RECT_STROKE: u16 = 2;
    pub const GRADIENT: u16 = 3;
    pub const MESH: u16 = 4;
    pub const LINE: u16 = 5;
    pub const CIRCLE_FILL: u16 = 6;
    pub const CIRCLE_STROKE: u16 = 7;
    pub const ARC: u16 = 8;
    pub const CONVEX: u16 = 9;
    pub const TEXT: u16 = 10;
    pub const IMAGE_UPLOAD: u16 = 11;
    pub const IMAGE: u16 = 12;
    pub const CLIP_PUSH: u16 = 13;
    pub const CLIP_POP: u16 = 14;
    pub const TOOLTIP: u16 = 15;
    pub const CURSOR: u16 = 16;
    pub const REPAINT_AFTER: u16 = 17;
}

/// The most vertices one mesh, line or polygon may have, and the largest
/// image side; hosts drop commands past these.
pub const MAX_POINTS: usize = 1 << 20;
pub const MAX_IMAGE_SIDE: u32 = 4096;

// ------------------------------------------------------------ canvas

/// The editor's display list for one frame, in the design space. Kept by
/// the SDK between frames and cleared before each `draw`, so drawing does
/// not allocate once its buffer has grown.
#[derive(Default)]
pub struct Canvas {
    buf: Vec<u8>,
    clips: u32,
    uploaded: Vec<u32>,
}

impl Canvas {
    pub fn new() -> Canvas {
        Canvas::default()
    }

    /// Starts a new frame (images already uploaded stay uploaded).
    pub fn clear(&mut self) {
        self.buf.clear();
        self.clips = 0;
    }

    /// The encoded display list.
    pub fn bytes(&self) -> &[u8] {
        &self.buf
    }

    /// Ends the frame: closes clips left open.
    pub fn finish(&mut self) {
        while self.clips > 0 {
            self.pop_clip();
        }
    }

    /// Makes the next [`Canvas::upload_image`] of every id upload again
    /// (AudiForm 2 keeps an editor's pictures for the editor's life, so
    /// this is rarely needed).
    pub fn forget_images(&mut self) {
        self.uploaded.clear();
    }

    fn begin(&mut self, op: u16) -> usize {
        let at = self.buf.len();
        self.buf.extend_from_slice(&op.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes());
        self.buf.extend_from_slice(&0u32.to_le_bytes());
        at
    }

    fn end(&mut self, at: usize) {
        let len = (self.buf.len() - at - 8) as u32;
        self.buf[at + 4..at + 8].copy_from_slice(&len.to_le_bytes());
    }

    fn f(&mut self, v: f32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn u(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn c(&mut self, c: Color32) {
        self.buf.extend_from_slice(&c.0);
    }

    fn p(&mut self, p: Pos2) {
        self.f(p.x);
        self.f(p.y);
    }

    fn r(&mut self, r: Rect) {
        self.p(r.min);
        self.p(r.max);
    }

    fn round(&mut self, r: Rounding) {
        for v in [r.nw, r.ne, r.sw, r.se] {
            self.f(v);
        }
    }

    pub fn rect_filled(&mut self, rect: Rect, rounding: impl Into<Rounding>, color: Color32) {
        let at = self.begin(op::RECT_FILL);
        self.r(rect);
        self.round(rounding.into());
        self.c(color);
        self.end(at);
    }

    pub fn rect_stroke(&mut self, rect: Rect, rounding: impl Into<Rounding>, stroke: impl Into<Stroke>) {
        let s = stroke.into();
        let at = self.begin(op::RECT_STROKE);
        self.r(rect);
        self.round(rounding.into());
        self.f(s.width);
        self.c(s.color);
        self.end(at);
    }

    /// A square-cornered gradient through `stops` (`t` from 0 at the top,
    /// or left, to 1 at the bottom, or right).
    pub fn gradient(&mut self, rect: Rect, horizontal: bool, stops: &[(f32, Color32)]) {
        let at = self.begin(op::GRADIENT);
        self.r(rect);
        self.u(horizontal as u32);
        self.u(stops.len() as u32);
        for (t, c) in stops {
            self.f(*t);
            self.c(*c);
        }
        self.end(at);
    }

    /// Top to bottom.
    pub fn vgradient(&mut self, rect: Rect, top: Color32, bottom: Color32) {
        self.gradient(rect, false, &[(0.0, top), (1.0, bottom)]);
    }

    /// Left to right.
    pub fn hgradient(&mut self, rect: Rect, left: Color32, right: Color32) {
        self.gradient(rect, true, &[(0.0, left), (1.0, right)]);
    }

    /// Triangles with a colour per corner.
    pub fn mesh(&mut self, mesh: &Mesh) {
        let at = self.begin(op::MESH);
        self.u(mesh.vertices.len() as u32);
        self.u(mesh.indices.len() as u32);
        for v in &mesh.vertices {
            self.p(v.pos);
            self.c(v.color);
        }
        for i in &mesh.indices {
            self.u(*i);
        }
        self.end(at);
    }

    fn polyline(&mut self, points: &[Pos2], closed: bool, stroke: Stroke) {
        let at = self.begin(op::LINE);
        self.f(stroke.width);
        self.c(stroke.color);
        self.u(closed as u32);
        self.u(points.len() as u32);
        for p in points {
            self.p(*p);
        }
        self.end(at);
    }

    pub fn line_segment(&mut self, points: [Pos2; 2], stroke: impl Into<Stroke>) {
        self.polyline(&points, false, stroke.into());
    }

    /// An open path through `points` (egui's `Shape::line`).
    pub fn line(&mut self, points: &[Pos2], stroke: impl Into<Stroke>) {
        self.polyline(points, false, stroke.into());
    }

    /// A closed path (egui's `Shape::closed_line`).
    pub fn closed_line(&mut self, points: &[Pos2], stroke: impl Into<Stroke>) {
        self.polyline(points, true, stroke.into());
    }

    pub fn circle_filled(&mut self, center: Pos2, radius: f32, color: Color32) {
        let at = self.begin(op::CIRCLE_FILL);
        self.p(center);
        self.f(radius);
        self.c(color);
        self.end(at);
    }

    pub fn circle_stroke(&mut self, center: Pos2, radius: f32, stroke: impl Into<Stroke>) {
        let s = stroke.into();
        let at = self.begin(op::CIRCLE_STROKE);
        self.p(center);
        self.f(radius);
        self.f(s.width);
        self.c(s.color);
        self.end(at);
    }

    /// Part of a circle's outline from angle `from` to `to` (radians; 0
    /// points right, positive turns clockwise on screen).
    pub fn arc(&mut self, center: Pos2, radius: f32, from: f32, to: f32, stroke: impl Into<Stroke>) {
        let s = stroke.into();
        let at = self.begin(op::ARC);
        self.p(center);
        self.f(radius);
        self.f(from);
        self.f(to);
        self.f(s.width);
        self.c(s.color);
        self.end(at);
    }

    /// A filled convex polygon with an outline (egui's
    /// `Shape::convex_polygon`).
    pub fn convex_polygon(&mut self, points: &[Pos2], fill: Color32, stroke: impl Into<Stroke>) {
        let s = stroke.into();
        let at = self.begin(op::CONVEX);
        self.c(fill);
        self.f(s.width);
        self.c(s.color);
        self.u(points.len() as u32);
        for p in points {
            self.p(*p);
        }
        self.end(at);
    }

    /// Text anchored at `pos` (one line; `\n` starts another).
    pub fn text(&mut self, pos: Pos2, align: Align2, text: impl AsRef<str>, font: FontId, color: Color32) {
        let at = self.begin(op::TEXT);
        self.p(pos);
        self.f(font.size);
        self.c(color);
        self.u(align.0[0] as u32 | (align.0[1] as u32) << 8);
        self.u(match font.family {
            FontFamily::Proportional => abi::FONT_PROPORTIONAL,
            FontFamily::Monospace => abi::FONT_MONOSPACE,
        });
        self.buf.extend_from_slice(text.as_ref().as_bytes());
        self.end(at);
    }

    /// Gives the host a picture (`rgba`: `width * height * 4` bytes,
    /// straight alpha, rows top to bottom) under `id`, once: later calls
    /// with an id already given do nothing (use [`Canvas::replace_image`]
    /// to change one). Draw it with [`Canvas::image`].
    pub fn upload_image(&mut self, id: u32, width: u32, height: u32, rgba: &[u8]) {
        if self.uploaded.contains(&id) {
            return;
        }
        self.replace_image(id, width, height, rgba);
    }

    /// Gives the host a picture under `id` now, replacing one it has.
    pub fn replace_image(&mut self, id: u32, width: u32, height: u32, rgba: &[u8]) {
        let n = width as usize * height as usize * 4;
        if rgba.len() < n || width == 0 || height == 0 {
            return;
        }
        let at = self.begin(op::IMAGE_UPLOAD);
        self.u(id);
        self.u(width);
        self.u(height);
        self.buf.extend_from_slice(&rgba[..n]);
        self.end(at);
        if !self.uploaded.contains(&id) {
            self.uploaded.push(id);
        }
    }

    /// Whether picture `id` was given to the host.
    pub fn has_image(&self, id: u32) -> bool {
        self.uploaded.contains(&id)
    }

    /// Draws picture `id` into `rect`; `uv` picks part of it (0..1 both
    /// ways; [`Rect::from_xyxy`]`(0, 0, 1, 1)` for all), `tint` multiplies
    /// it ([`Color32::WHITE`] for none).
    pub fn image(&mut self, id: u32, rect: Rect, uv: Rect, tint: Color32) {
        let at = self.begin(op::IMAGE);
        self.u(id);
        self.r(rect);
        self.r(uv);
        self.c(tint);
        self.end(at);
    }

    /// Clips what follows to `rect` (inside any clip already set) until
    /// the matching [`Canvas::pop_clip`].
    pub fn push_clip(&mut self, rect: Rect) {
        let at = self.begin(op::CLIP_PUSH);
        self.r(rect);
        self.end(at);
        self.clips += 1;
    }

    pub fn pop_clip(&mut self) {
        if self.clips == 0 {
            return;
        }
        let at = self.begin(op::CLIP_POP);
        self.end(at);
        self.clips -= 1;
    }

    /// Draws `f` clipped to `rect` (egui's `painter.with_clip_rect`).
    pub fn clipped<R>(&mut self, rect: Rect, f: impl FnOnce(&mut Canvas) -> R) -> R {
        self.push_clip(rect);
        let r = f(self);
        self.pop_clip();
        r
    }

    /// A tip shown by the pointer this frame (egui's `on_hover_text`).
    pub fn tooltip(&mut self, text: impl AsRef<str>) {
        let at = self.begin(op::TOOLTIP);
        self.buf.extend_from_slice(text.as_ref().as_bytes());
        self.end(at);
    }

    /// The pointer's shape this frame.
    pub fn cursor(&mut self, cursor: Cursor) {
        let at = self.begin(op::CURSOR);
        self.u(cursor.code());
        self.end(at);
    }

    /// Asks for another frame within `seconds` even with no input (for a
    /// meter or an animation). The host draws editors only while their
    /// window shows.
    pub fn repaint_after(&mut self, seconds: f32) {
        let at = self.begin(op::REPAINT_AFTER);
        self.f(seconds);
        self.end(at);
    }
}

// ------------------------------------------------------------ decoding

/// One decoded display-list command (for hosts). Geometry is in the
/// design space; slices point into the list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command<'a> {
    /// rect (4 f32), rounding (4 f32), colour.
    RectFill { rect: Rect, rounding: Rounding, color: Color32 },
    /// rect, rounding, width f32, colour.
    RectStroke { rect: Rect, rounding: Rounding, stroke: Stroke },
    /// rect, horizontal u32, count u32, then count x (t f32, colour).
    Gradient { rect: Rect, horizontal: bool, stops: Stops<'a> },
    /// vertex count u32, index count u32, vertices (x, y, colour), indices u32.
    Mesh { vertices: Points<'a>, indices: Indices<'a> },
    /// width, colour, closed u32, count u32, points (x, y).
    Line { stroke: Stroke, closed: bool, points: Points<'a> },
    /// centre, radius, colour.
    CircleFill { center: Pos2, radius: f32, color: Color32 },
    /// centre, radius, width, colour.
    CircleStroke { center: Pos2, radius: f32, stroke: Stroke },
    /// centre, radius, from, to, width, colour.
    Arc { center: Pos2, radius: f32, from: f32, to: f32, stroke: Stroke },
    /// fill, width, colour, count u32, points.
    Convex { fill: Color32, stroke: Stroke, points: Points<'a> },
    /// pos, size, colour, align u32 (h | v << 8), font u32, UTF-8 to the end.
    Text { pos: Pos2, size: f32, color: Color32, align: Align2, family: FontFamily, text: &'a str },
    /// id, width, height, RGBA (straight alpha) to the end.
    ImageUpload { id: u32, width: u32, height: u32, rgba: &'a [u8] },
    /// id, rect, uv rect, tint.
    Image { id: u32, rect: Rect, uv: Rect, tint: Color32 },
    /// rect.
    ClipPush { rect: Rect },
    ClipPop,
    /// UTF-8 to the end.
    Tooltip { text: &'a str },
    /// code u32.
    Cursor { cursor: Cursor },
    /// seconds f32.
    RepaintAfter { seconds: f32 },
}

/// Points (with a colour each, for a mesh's vertices) in a command.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Points<'a> {
    data: &'a [u8],
    stride: usize,
}

impl<'a> Points<'a> {
    pub fn len(&self) -> usize {
        self.data.len() / self.stride
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, i: usize) -> (Pos2, Color32) {
        let b = &self.data[i * self.stride..];
        let p = pos2(rf(b, 0), rf(b, 4));
        let c = if self.stride >= 12 {
            Color32::from_bits(ru(b, 8))
        } else {
            Color32::TRANSPARENT
        };
        (p, c)
    }

    pub fn iter(&self) -> impl Iterator<Item = Pos2> + 'a {
        let s = *self;
        (0..s.len()).map(move |i| s.get(i).0)
    }
}

/// A mesh's indices in a command.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Indices<'a> {
    data: &'a [u8],
}

impl<'a> Indices<'a> {
    pub fn len(&self) -> usize {
        self.data.len() / 4
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = u32> + 'a {
        self.data.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
    }
}

/// A gradient's stops in a command.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stops<'a> {
    data: &'a [u8],
}

impl<'a> Stops<'a> {
    pub fn len(&self) -> usize {
        self.data.len() / 8
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (f32, Color32)> + 'a {
        self.data
            .chunks_exact(8)
            .map(|c| (rf(c, 0), Color32::from_bits(ru(c, 4))))
    }
}

fn ru(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn rf(b: &[u8], at: usize) -> f32 {
    f32::from_bits(ru(b, at))
}

/// Reads a payload field by field, failing (None) past its end.
struct Rd<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let s = self.b.get(self.at..end)?;
        self.at = end;
        Some(s)
    }

    fn u(&mut self) -> Option<u32> {
        self.take(4).map(|s| ru(s, 0))
    }

    fn f(&mut self) -> Option<f32> {
        self.u().map(f32::from_bits)
    }

    fn c(&mut self) -> Option<Color32> {
        self.u().map(Color32::from_bits)
    }

    fn p(&mut self) -> Option<Pos2> {
        Some(pos2(self.f()?, self.f()?))
    }

    fn r(&mut self) -> Option<Rect> {
        Some(Rect::from_min_max(self.p()?, self.p()?))
    }

    fn round(&mut self) -> Option<Rounding> {
        Some(Rounding {
            nw: self.f()?,
            ne: self.f()?,
            sw: self.f()?,
            se: self.f()?,
        })
    }

    fn rest(&mut self) -> &'a [u8] {
        let s = &self.b[self.at.min(self.b.len())..];
        self.at = self.b.len();
        s
    }

    fn points(&mut self, n: u32, stride: usize) -> Option<Points<'a>> {
        if n as usize > MAX_POINTS {
            return None;
        }
        Some(Points {
            data: self.take(n as usize * stride)?,
            stride,
        })
    }
}

fn decode(op: u16, b: &[u8]) -> Option<Command<'_>> {
    let mut r = Rd { b, at: 0 };
    Some(match op {
        op::RECT_FILL => Command::RectFill {
            rect: r.r()?,
            rounding: r.round()?,
            color: r.c()?,
        },
        op::RECT_STROKE => Command::RectStroke {
            rect: r.r()?,
            rounding: r.round()?,
            stroke: Stroke {
                width: r.f()?,
                color: r.c()?,
            },
        },
        op::GRADIENT => {
            let rect = r.r()?;
            let horizontal = r.u()? != 0;
            let n = r.u()? as usize;
            if n > 256 {
                return None;
            }
            Command::Gradient {
                rect,
                horizontal,
                stops: Stops { data: r.take(n * 8)? },
            }
        }
        op::MESH => {
            let nv = r.u()?;
            let ni = r.u()?;
            if ni as usize > MAX_POINTS * 3 {
                return None;
            }
            let vertices = r.points(nv, 12)?;
            let indices = Indices {
                data: r.take(ni as usize * 4)?,
            };
            Command::Mesh { vertices, indices }
        }
        op::LINE => {
            let stroke = Stroke {
                width: r.f()?,
                color: r.c()?,
            };
            let closed = r.u()? != 0;
            let n = r.u()?;
            Command::Line {
                stroke,
                closed,
                points: r.points(n, 8)?,
            }
        }
        op::CIRCLE_FILL => Command::CircleFill {
            center: r.p()?,
            radius: r.f()?,
            color: r.c()?,
        },
        op::CIRCLE_STROKE => Command::CircleStroke {
            center: r.p()?,
            radius: r.f()?,
            stroke: Stroke {
                width: r.f()?,
                color: r.c()?,
            },
        },
        op::ARC => Command::Arc {
            center: r.p()?,
            radius: r.f()?,
            from: r.f()?,
            to: r.f()?,
            stroke: Stroke {
                width: r.f()?,
                color: r.c()?,
            },
        },
        op::CONVEX => {
            let fill = r.c()?;
            let stroke = Stroke {
                width: r.f()?,
                color: r.c()?,
            };
            let n = r.u()?;
            Command::Convex {
                fill,
                stroke,
                points: r.points(n, 8)?,
            }
        }
        op::TEXT => {
            let pos = r.p()?;
            let size = r.f()?;
            let color = r.c()?;
            let a = r.u()?;
            let family = if r.u()? == abi::FONT_MONOSPACE {
                FontFamily::Monospace
            } else {
                FontFamily::Proportional
            };
            let text = std::str::from_utf8(r.rest()).ok()?;
            Command::Text {
                pos,
                size,
                color,
                align: Align2([(a & 0xff).min(2) as u8, ((a >> 8) & 0xff).min(2) as u8]),
                family,
                text,
            }
        }
        op::IMAGE_UPLOAD => {
            let id = r.u()?;
            let width = r.u()?;
            let height = r.u()?;
            if width == 0 || height == 0 || width > MAX_IMAGE_SIDE || height > MAX_IMAGE_SIDE {
                return None;
            }
            let rgba = r.take(width as usize * height as usize * 4)?;
            Command::ImageUpload {
                id,
                width,
                height,
                rgba,
            }
        }
        op::IMAGE => Command::Image {
            id: r.u()?,
            rect: r.r()?,
            uv: r.r()?,
            tint: r.c()?,
        },
        op::CLIP_PUSH => Command::ClipPush { rect: r.r()? },
        op::CLIP_POP => Command::ClipPop,
        op::TOOLTIP => Command::Tooltip {
            text: std::str::from_utf8(r.rest()).ok()?,
        },
        op::CURSOR => Command::Cursor {
            cursor: Cursor::from_code(r.u()?),
        },
        op::REPAINT_AFTER => Command::RepaintAfter { seconds: r.f()? },
        _ => return None,
    })
}

/// The commands in an encoded display list, in order. Unknown or
/// malformed commands are skipped; a list cut short ends there.
pub fn commands(list: &[u8]) -> impl Iterator<Item = Command<'_>> {
    let mut at = 0usize;
    std::iter::from_fn(move || loop {
        let head = list.get(at..at + 8)?;
        let op = u16::from_le_bytes([head[0], head[1]]);
        let len = ru(head, 4) as usize;
        let start = at + 8;
        let end = start.checked_add(len)?;
        let body = list.get(start..end)?;
        at = end;
        if let Some(c) = decode(op, body) {
            return Some(c);
        }
    })
}

// ------------------------------------------------------------ input

/// What the pointer and keys do this frame, in the design space.
#[derive(Clone, Copy, Debug)]
pub struct Input {
    raw: abi::EditorInput,
    /// The pointer, while it is over the editor or the button is down.
    pub pointer: Option<Pos2>,
    /// Where the primary button last went down (kept after it is let go,
    /// until the next press).
    pub press_origin: Option<Pos2>,
    /// The primary button is down (it went down over the editor).
    pub down: bool,
    /// It went down this frame.
    pub pressed: bool,
    /// It came up this frame.
    pub released: bool,
    /// This frame's release finished a double click.
    pub double_clicked: bool,
    /// The right button was clicked this frame.
    pub secondary_clicked: bool,
    /// Pointer movement since the last frame while the button is down.
    pub drag_delta: Vec2,
    /// Wheel notches this frame (up and right positive).
    pub wheel: Vec2,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    /// Ctrl, or Cmd on a Mac.
    pub command: bool,
    /// Screen points per design unit now.
    pub scale: f32,
    /// Seconds, from a clock that only goes forward.
    pub time: f64,
}

impl Input {
    /// Reads the host's input (a struct of any size: fields it lacks are
    /// zero).
    ///
    /// # Safety
    /// `raw` must point at an [`abi::EditorInput`] of `raw.size` bytes.
    pub unsafe fn from_raw(raw: *const abi::EditorInput) -> Input {
        let mut v = std::mem::MaybeUninit::<abi::EditorInput>::zeroed();
        if !raw.is_null() {
            let size = std::ptr::read(raw as *const u32) as usize;
            let n = size.min(std::mem::size_of::<abi::EditorInput>());
            std::ptr::copy_nonoverlapping(raw as *const u8, v.as_mut_ptr() as *mut u8, n);
        }
        // SAFETY: zero is valid for every field (null pointers, None).
        Input::from_struct(v.assume_init())
    }

    /// From an input struct (tests, other hosts).
    pub fn from_struct(raw: abi::EditorInput) -> Input {
        let f = raw.flags;
        let has = |b: u32| f & b != 0;
        let fin = |v: f32| if v.is_finite() { v } else { 0.0 };
        Input {
            raw,
            pointer: (has(abi::INPUT_HOVER) || has(abi::INPUT_DOWN))
                .then(|| pos2(fin(raw.pointer_x), fin(raw.pointer_y))),
            press_origin: has(abi::INPUT_HAS_PRESS).then(|| pos2(fin(raw.press_x), fin(raw.press_y))),
            down: has(abi::INPUT_DOWN),
            pressed: has(abi::INPUT_PRESSED),
            released: has(abi::INPUT_RELEASED),
            double_clicked: has(abi::INPUT_DOUBLE_CLICKED),
            secondary_clicked: has(abi::INPUT_SECONDARY_CLICKED),
            drag_delta: vec2(fin(raw.drag_x), fin(raw.drag_y)),
            wheel: vec2(fin(raw.wheel_x), fin(raw.wheel_y)),
            shift: has(abi::INPUT_SHIFT),
            ctrl: has(abi::INPUT_CTRL),
            alt: has(abi::INPUT_ALT),
            command: has(abi::INPUT_COMMAND),
            scale: if raw.scale.is_finite() && raw.scale > 0.0 {
                raw.scale
            } else {
                1.0
            },
            time: if raw.time.is_finite() { raw.time } else { 0.0 },
        }
    }

    /// The raw struct the host gave.
    pub fn raw(&self) -> &abi::EditorInput {
        &self.raw
    }

    /// Fine adjustment wanted (Shift or Ctrl held).
    pub fn fine(&self) -> bool {
        self.shift || self.ctrl
    }

    /// The pointer is over `rect` (and no press elsewhere is being
    /// dragged).
    pub fn hovered(&self, rect: Rect) -> bool {
        let Some(p) = self.pointer else {
            return false;
        };
        rect.contains(p) && (!self.down || self.press_in(rect))
    }

    /// The current (or last) press began in `rect`.
    pub fn press_in(&self, rect: Rect) -> bool {
        self.press_origin.is_some_and(|p| rect.contains(p))
    }

    /// The button went down in `rect` this frame (egui's `drag_started`).
    pub fn pressed_in(&self, rect: Rect) -> bool {
        self.pressed && self.press_in(rect)
    }

    /// The button is held after going down in `rect` (egui's
    /// `is_pointer_button_down_on`, and `dragged` while it moves).
    pub fn held(&self, rect: Rect) -> bool {
        self.down && self.press_in(rect)
    }

    /// Held in `rect` and moving.
    pub fn dragged(&self, rect: Rect) -> bool {
        self.held(rect) && self.drag_delta != Vec2::ZERO
    }

    /// The button came up this frame after going down in `rect` (wherever
    /// it is now: the end of a drag).
    pub fn released_from(&self, rect: Rect) -> bool {
        self.released && self.press_in(rect)
    }

    /// A click in `rect`: down and up inside it (egui's `clicked`).
    pub fn clicked(&self, rect: Rect) -> bool {
        self.released_from(rect) && self.pointer.is_some_and(|p| rect.contains(p))
    }

    /// A double click in `rect`.
    pub fn double_clicked_in(&self, rect: Rect) -> bool {
        self.double_clicked && self.clicked(rect)
    }

    /// A right click in `rect`.
    pub fn secondary_clicked_in(&self, rect: Rect) -> bool {
        self.secondary_clicked && self.pointer.is_some_and(|p| rect.contains(p))
    }

    /// The width `text` takes at `font`, as AudiForm 2 lays it out (an
    /// estimate when the host cannot say).
    pub fn text_width(&self, text: &str, font: FontId) -> f32 {
        let family = match font.family {
            FontFamily::Proportional => abi::FONT_PROPORTIONAL,
            FontFamily::Monospace => abi::FONT_MONOSPACE,
        };
        if let Some(m) = self.raw.measure_text {
            // SAFETY: the host gave the function and its context for this
            // call to `draw`.
            let w = unsafe { m(self.raw.host, family, font.size, abi::Str::new(text)) };
            if w.is_finite() && w >= 0.0 {
                return w;
            }
        }
        let k = if family == abi::FONT_MONOSPACE { 0.6 } else { 0.55 };
        text.chars().count() as f32 * font.size * k
    }
}

impl Default for Input {
    fn default() -> Input {
        // SAFETY: zero is valid for every field.
        Input::from_struct(unsafe { std::mem::zeroed() })
    }
}

// ------------------------------------------------------------ params

/// The plug-in's parameters as the editor sees them this frame: their
/// values now (read them to draw) and the way to move them (the host
/// records automation, undo and the slot's saved values, as it does for
/// its own panel).
///
/// A drag is a gesture: [`Params::begin_edit`] on the press, any number
/// of [`Params::set`] while it moves, [`Params::end_edit`] on the
/// release; the host makes it one undo step. A `set` outside a gesture
/// is a step by itself (a click on a button).
pub struct Params<'a> {
    list: &'a [Param],
    values: &'a mut [f32],
    text_fn: &'a dyn Fn(u32, f32) -> Option<String>,
    edits: &'a mut Vec<EditEvent>,
    bypassed: bool,
}

impl<'a> Params<'a> {
    /// A view over `values` (in `list` order). Edits go to `edits`.
    pub fn new(
        list: &'a [Param],
        values: &'a mut [f32],
        text_fn: &'a dyn Fn(u32, f32) -> Option<String>,
        edits: &'a mut Vec<EditEvent>,
        bypassed: bool,
    ) -> Params<'a> {
        Params {
            list,
            values,
            text_fn,
            edits,
            bypassed,
        }
    }

    fn index(&self, id: u32) -> Option<usize> {
        self.list.iter().position(|p| p.id == id)
    }

    /// Every parameter, in the plug-in's order.
    pub fn list(&self) -> &[Param] {
        self.list
    }

    pub fn param(&self, id: u32) -> Option<&Param> {
        self.list.iter().find(|p| p.id == id)
    }

    /// Parameter `id`'s value now, in its own units (0 when unknown).
    pub fn get(&self, id: u32) -> f32 {
        match self.index(id) {
            Some(i) => self.values.get(i).copied().unwrap_or(self.list[i].default),
            None => 0.0,
        }
    }

    /// Its value as 0..1 along the control's travel.
    pub fn normalized(&self, id: u32) -> f32 {
        self.param(id).map_or(0.0, |p| p.normalize(self.get(id)) as f32)
    }

    /// Its value as text ("440 Hz"), the plug-in's wording or the host's.
    pub fn text(&self, id: u32) -> String {
        self.text_of(id, self.get(id))
    }

    /// `value` of parameter `id` as text.
    pub fn text_of(&self, id: u32, value: f32) -> String {
        (self.text_fn)(id, value)
            .or_else(|| self.param(id).map(|p| p.text(value)))
            .unwrap_or_default()
    }

    /// A gesture on `id` starts (a press on its control).
    pub fn begin_edit(&mut self, id: u32) {
        self.edits.push(EditEvent {
            kind: abi::EDIT_BEGIN,
            id,
            value: 0.0,
        });
    }

    /// `id` takes `value` (own units; kept in range and on its steps).
    pub fn set(&mut self, id: u32, value: f32) {
        let Some(i) = self.index(id) else {
            return;
        };
        let p = &self.list[i];
        let v = p.plain(p.normalize(value));
        if let Some(x) = self.values.get_mut(i) {
            *x = v;
        }
        self.edits.push(EditEvent {
            kind: abi::EDIT_SET,
            id,
            value: v,
        });
    }

    /// `id` takes the value `n` (0..1) along its travel.
    pub fn set_normalized(&mut self, id: u32, n: f32) {
        if let Some(p) = self.param(id) {
            let v = p.plain(n as f64);
            self.set(id, v);
        }
    }

    /// The gesture on `id` ends (the release).
    pub fn end_edit(&mut self, id: u32) {
        self.edits.push(EditEvent {
            kind: abi::EDIT_END,
            id,
            value: 0.0,
        });
    }

    /// `id` back to its default, as one step.
    pub fn reset(&mut self, id: u32) {
        if let Some(d) = self.param(id).map(|p| p.default) {
            self.begin_edit(id);
            self.set(id, d);
            self.end_edit(id);
        }
    }

    /// The slot is bypassed (its power off).
    pub fn bypassed(&self) -> bool {
        self.bypassed
    }

    /// Bypasses the slot, or turns it back on (one undo step).
    pub fn set_bypassed(&mut self, on: bool) {
        self.bypassed = on;
        self.edits.push(EditEvent {
            kind: abi::EDIT_BYPASS,
            id: 0,
            value: if on { 1.0 } else { 0.0 },
        });
    }
}

// ------------------------------------------------------------ the trait

/// A plug-in's own panel. Made by [`crate::Plugin::editor`]; drawn on the
/// interface thread, one frame at a time, while its window shows.
pub trait Editor: Send {
    /// The design space's width and height: every coordinate `draw` uses
    /// is in it, and the host keeps its aspect ratio when it scales it.
    fn size(&self) -> (f32, f32);

    /// Screen points per design unit at the window's default size (the
    /// host multiplies by the user's interface scale).
    fn scale(&self) -> f32 {
        1.0
    }

    /// One frame: react to `input`, move parameters through `params`,
    /// draw on `canvas` (cleared before each call).
    fn draw(&mut self, canvas: &mut Canvas, input: &Input, params: &mut Params<'_>);
}

// ------------------------------------------------------------ controls

/// Ready-made interaction for the usual controls. Each takes the
/// control's rectangle, sends the gesture through [`Params`] and leaves
/// the drawing to you.
pub mod controls {
    use super::{Input, Params, Rect};

    /// A knob (or any control dragged up and right to raise it): drag
    /// (Shift or Ctrl for fine), double-click for the default, wheel in
    /// steps of 2 %. `speed`: travel (0..1) per design unit dragged.
    /// True while it is being dragged.
    pub fn knob(input: &Input, params: &mut Params<'_>, id: u32, rect: Rect, speed: f32) -> bool {
        if input.double_clicked_in(rect) {
            params.reset(id);
            return false;
        }
        if input.pressed_in(rect) {
            params.begin_edit(id);
        }
        let held = input.held(rect);
        if held && input.drag_delta != super::Vec2::ZERO {
            let fine = if input.fine() { 0.2 } else { 1.0 };
            let d = (input.drag_delta.x - input.drag_delta.y) * speed * fine;
            let n = (params.normalized(id) + d).clamp(0.0, 1.0);
            params.set_normalized(id, n);
        }
        if input.released_from(rect) {
            params.end_edit(id);
        }
        if !input.down && input.wheel.y != 0.0 && input.hovered(rect) {
            let steps = params.param(id).map_or(0, |p| p.steps);
            let n = params.normalized(id);
            let to = if steps > 0 {
                n + input.wheel.y.signum() / steps as f32
            } else {
                n + input.wheel.y * 0.02
            };
            params.begin_edit(id);
            params.set_normalized(id, to.clamp(0.0, 1.0));
            params.end_edit(id);
        }
        held
    }

    /// A fader whose cap follows the pointer: `value_at(y)` turns a
    /// design-space y into the parameter's value. Double-click for the
    /// default. True while it is being dragged.
    pub fn fader(
        input: &Input,
        params: &mut Params<'_>,
        id: u32,
        rect: Rect,
        value_at: impl Fn(f32) -> f32,
    ) -> bool {
        if input.double_clicked_in(rect) {
            params.reset(id);
            return false;
        }
        if input.pressed_in(rect) {
            params.begin_edit(id);
        }
        let held = input.held(rect);
        if held && (input.pressed || input.drag_delta != super::Vec2::ZERO) {
            if let Some(p) = input.pointer {
                params.set(id, value_at(p.y));
            }
        }
        if input.released_from(rect) {
            params.end_edit(id);
        }
        held
    }

    /// A button that flips an on/off parameter when clicked. True on the
    /// click.
    pub fn toggle(input: &Input, params: &mut Params<'_>, id: u32, rect: Rect) -> bool {
        if input.clicked(rect) {
            let on = params.get(id) >= 0.5;
            params.set(id, if on { 0.0 } else { 1.0 });
            return true;
        }
        false
    }

    /// A button that sets a parameter to `value` when clicked (one of a
    /// row of choices). True on the click.
    pub fn choose(input: &Input, params: &mut Params<'_>, id: u32, rect: Rect, value: f32) -> bool {
        if input.clicked(rect) {
            params.set(id, value);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_comes_back_as_it_went() {
        let mut c = Canvas::new();
        let r = Rect::from_xyxy(1.0, 2.0, 30.0, 40.0);
        c.rect_filled(r, Rounding { nw: 1.0, ne: 2.0, sw: 3.0, se: 4.0 }, Color32::RED);
        c.rect_stroke(r, 2.0, Stroke::new(1.5, Color32::WHITE));
        c.vgradient(r, Color32::BLACK, Color32::WHITE);
        let mut m = Mesh::default();
        m.colored_vertex(pos2(0.0, 0.0), Color32::RED);
        m.colored_vertex(pos2(1.0, 0.0), Color32::GREEN);
        m.colored_vertex(pos2(0.0, 1.0), Color32::WHITE);
        m.add_triangle(0, 1, 2);
        c.mesh(&m);
        c.line(&[pos2(0.0, 0.0), pos2(5.0, 5.0), pos2(9.0, 0.0)], Stroke::new(1.0, Color32::GRAY));
        c.circle_filled(pos2(5.0, 5.0), 3.0, Color32::YELLOW);
        c.circle_stroke(pos2(5.0, 5.0), 4.0, Stroke::new(0.5, Color32::BLACK));
        c.arc(pos2(5.0, 5.0), 6.0, 0.5, 2.0, Stroke::new(1.0, Color32::WHITE));
        c.convex_polygon(&[pos2(0.0, 0.0), pos2(4.0, 0.0), pos2(2.0, 3.0)], Color32::GREEN, Stroke::NONE);
        c.push_clip(r);
        c.text(pos2(3.0, 4.0), Align2::RIGHT_BOTTOM, "−∞ dB", FontId::monospace(6.5), Color32::WHITE);
        c.pop_clip();
        c.upload_image(7, 1, 1, &[1, 2, 3, 4]);
        c.upload_image(7, 1, 1, &[9, 9, 9, 9]);
        c.image(7, r, Rect::from_xyxy(0.0, 0.0, 1.0, 1.0), Color32::WHITE);
        c.tooltip("Tip");
        c.cursor(Cursor::Grab);
        c.repaint_after(0.05);
        c.pop_clip(); // one too many: ignored
        let v: Vec<Command> = commands(c.bytes()).collect();
        assert_eq!(v.len(), 17, "{v:?}");
        assert!(matches!(v[0], Command::RectFill { rounding: Rounding { se, .. }, color, .. } if se == 4.0 && color == Color32::RED));
        match v[3] {
            Command::Mesh { vertices, indices } => {
                assert_eq!(vertices.len(), 3);
                assert_eq!(vertices.get(1), (pos2(1.0, 0.0), Color32::GREEN));
                assert_eq!(indices.iter().collect::<Vec<_>>(), vec![0, 1, 2]);
            }
            ref o => panic!("{o:?}"),
        }
        match v[10] {
            Command::Text { text, align, family, size, .. } => {
                assert_eq!(text, "−∞ dB");
                assert_eq!(align, Align2::RIGHT_BOTTOM);
                assert_eq!(family, FontFamily::Monospace);
                assert_eq!(size, 6.5);
            }
            ref o => panic!("{o:?}"),
        }
        assert!(matches!(v[12], Command::ImageUpload { id: 7, rgba: [1, 2, 3, 4], .. }));
        assert!(matches!(v[16], Command::RepaintAfter { seconds } if seconds == 0.05));
        // A list cut short, and garbage, end quietly.
        let cut = &c.bytes()[..c.bytes().len() - 3];
        assert_eq!(commands(cut).count(), 16);
        assert_eq!(commands(&[0xff; 7]).count(), 0);
        let mut junk = vec![99u8, 0, 0, 0, 4, 0, 0, 0, 1, 2, 3, 4];
        junk.extend_from_slice(&c.bytes()[..]);
        assert_eq!(commands(&junk).count(), 17, "an unknown op is skipped");
    }

    #[test]
    fn colours_match_egui() {
        // Values egui 0.29 gives for the same calls.
        assert_eq!(Color32::from_rgba_unmultiplied(255, 220, 160, 60).to_array()[3], 60);
        assert_eq!(Color32::from_rgba_unmultiplied(255, 255, 255, 128).to_array(), [188, 188, 188, 128]);
        assert_eq!(Color32::from_white_alpha(128).to_array(), [188, 188, 188, 128]);
        assert_eq!(Color32::from_rgb(200, 100, 50).gamma_multiply(0.5).to_array(), [100, 50, 25, 128]);
    }

    #[test]
    fn a_knob_drag_is_one_gesture() {
        let list = vec![Param::new(3, "Gain", 0.0, 10.0, 5.0)];
        let mut values = vec![5.0];
        let mut edits = Vec::new();
        let text = |_: u32, _: f32| None;
        let r = Rect::from_center_size(pos2(50.0, 50.0), vec2(20.0, 20.0));
        let frame = |flags: u32, dy: f32, values: &mut Vec<f32>, edits: &mut Vec<EditEvent>| {
            let mut raw: abi::EditorInput = unsafe { std::mem::zeroed() };
            raw.flags = flags | abi::INPUT_HAS_PRESS;
            raw.pointer_x = 50.0;
            raw.pointer_y = 50.0 + dy;
            raw.press_x = 50.0;
            raw.press_y = 50.0;
            raw.drag_y = dy;
            let input = Input::from_struct(raw);
            let mut p = Params::new(&list, values, &text, edits, false);
            controls::knob(&input, &mut p, 3, r, 0.01);
        };
        frame(abi::INPUT_HOVER | abi::INPUT_DOWN | abi::INPUT_PRESSED, 0.0, &mut values, &mut edits);
        frame(abi::INPUT_HOVER | abi::INPUT_DOWN, -10.0, &mut values, &mut edits);
        frame(abi::INPUT_HOVER | abi::INPUT_RELEASED, 0.0, &mut values, &mut edits);
        let kinds: Vec<u32> = edits.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, vec![abi::EDIT_BEGIN, abi::EDIT_SET, abi::EDIT_END]);
        assert!((values[0] - 6.0).abs() < 1e-4, "{}", values[0]);
    }
}
