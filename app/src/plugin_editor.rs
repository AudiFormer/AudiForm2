// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! A native plug-in's own panel in its window (the SDK side is
//! `af2_plugin::editor`; see docs/native-plugins.md).
//!
//! Each frame the window shows, the plug-in's editor gets the pointer and
//! keys (in its design space) and every parameter's value, and hands back
//! a display list and its parameter gestures. The list is drawn here with
//! the app's painter and fonts, scaled to the window keeping the aspect
//! ratio; pictures it uploads become textures once, kept by id. The
//! gestures go back to the caller, which moves the slot's values as the
//! device panel does (undo, automation, saved values).
//!
//! A panel that panics stops for good (until the plug-in reloads): the
//! window says so and shows the device panel instead. The sound carries
//! on: the editor is an object apart from the playing instance.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::Arc;

use egui::{pos2, vec2, Color32, Pos2, Rect, Sense, Shape, Stroke, Vec2};

use af2_native::Instance;
use af2_plugin::abi;
use af2_plugin::editor::{self as pe, Command};
use af2_plugin::host;

/// A parameter gesture from a plug-in's panel (values 0..1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edit {
    Begin(u32),
    Set(u32, f64),
    End(u32),
    Bypass(bool),
}

/// One running copy's panel.
struct Ed {
    /// The copy and the library it was made from: a reloaded plug-in or
    /// a fresh copy gets a fresh editor.
    who: (usize, u64),
    handle: Option<host::Editor>,
    size: abi::EditorSize,
    failed: Option<String>,
    textures: HashMap<u32, egui::TextureHandle>,
    /// Where the primary button went down (design space), and whether
    /// that press is the editor's.
    press: Option<pe::Pos2>,
    tracking: bool,
    /// Gestures begun and not yet ended.
    open: Vec<u32>,
    values: Vec<f32>,
    /// The pass it was last drawn in (unused ones are dropped).
    used: u64,
}

thread_local! {
    static EDS: RefCell<HashMap<String, Ed>> = RefCell::new(HashMap::new());
    /// Copies whose window shows the device panel by choice.
    static GENERIC: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

fn who(inst: &Arc<Instance>) -> (usize, u64) {
    (Arc::as_ptr(inst) as usize, inst.lib.generation)
}

/// Makes (or keeps) the editor of copy `key`.
fn ensure(eds: &mut HashMap<String, Ed>, key: &str, inst: &Arc<Instance>) {
    let w = who(inst);
    if eds.get(key).is_some_and(|e| e.who == w) {
        return;
    }
    let mut handle = inst.create_editor();
    let mut failed = None;
    let size = match handle.as_mut().map(|h| h.size()) {
        Some(Ok(s)) => s,
        Some(Err(why)) => {
            failed = Some(why);
            abi::EditorSize::default()
        }
        None => abi::EditorSize::default(),
    };
    eds.insert(
        key.to_string(),
        Ed {
            who: w,
            handle,
            size,
            failed,
            textures: HashMap::new(),
            press: None,
            tracking: false,
            open: Vec::new(),
            values: Vec::with_capacity(inst.params().len()),
            used: 0,
        },
    );
}

/// Whether copy `key`'s plug-in draws a panel of its own that works now.
pub fn available(key: &str, inst: &Arc<Instance>) -> bool {
    if !inst.lib.info().has_editor || inst.is_failed() {
        return false;
    }
    EDS.with(|e| {
        let mut eds = e.borrow_mut();
        ensure(&mut eds, key, inst);
        eds.get(key)
            .is_some_and(|e| e.handle.is_some() && e.failed.is_none())
    })
}

/// Why copy `key`'s own panel stopped (it panicked), if it did.
pub fn failure(key: &str) -> Option<String> {
    EDS.with(|e| e.borrow().get(key).and_then(|e| e.failed.clone()))
}

/// The window shows the device panel instead of the plug-in's own.
pub fn generic(key: &str) -> bool {
    GENERIC.with(|g| g.borrow().contains(key))
}

pub fn set_generic(key: &str, on: bool) {
    GENERIC.with(|g| {
        let mut g = g.borrow_mut();
        if on {
            g.insert(key.to_string());
        } else {
            g.remove(key);
        }
    });
}

/// Whether the window draws the plug-in's own panel now.
pub fn showing(key: &str, inst: &Arc<Instance>) -> bool {
    available(key, inst) && !generic(key)
}

/// The Generic Controls switch for the window's header (only for
/// plug-ins with a working panel of their own).
pub fn generic_toggle(ui: &mut egui::Ui, key: &str, inst: &Arc<Instance>) {
    if !available(key, inst) {
        return;
    }
    let mut on = generic(key);
    if ui
        .selectable_label(on, crate::i18n::tr("Generic Controls"))
        .on_hover_text(crate::i18n::tr(
            "Show AudiForm 2's device panel instead of the plug-in's own (and back)",
        ))
        .clicked()
    {
        on = !on;
        set_generic(key, on);
    }
}

/// Room around the panel in its window: the header rows above it and
/// the window's margins.
const CHROME: Vec2 = vec2(18.0, 120.0);

/// The window's size at first: the panel at its preferred zoom (screen
/// points, so at the user's interface scale), within the screen.
pub fn window_size(ctx: &egui::Context, key: &str, inst: &Arc<Instance>) -> Option<Vec2> {
    if !showing(key, inst) {
        return None;
    }
    let s = EDS.with(|e| e.borrow().get(key).map(|e| e.size))?;
    let want = vec2(s.width, s.height) * s.scale;
    let room = (ctx.screen_rect().size() * 0.9 - CHROME).max(vec2(160.0, 90.0));
    let k = (room.x / want.x).min(room.y / want.y).min(1.0);
    Some(want * k + CHROME)
}

/// The host side of `measure_text`: the app's fonts.
struct Measure {
    ctx: egui::Context,
    scale: f32,
}

unsafe extern "C" fn measure(host: *mut c_void, font: u32, size: f32, text: abi::Str) -> f32 {
    let Some(m) = (host as *const Measure).as_ref() else {
        return -1.0;
    };
    let s = m.scale.max(0.01);
    let px = (size * s).clamp(1.0, 512.0);
    let family = if font == abi::FONT_MONOSPACE {
        egui::FontFamily::Monospace
    } else {
        egui::FontFamily::Proportional
    };
    let text = text.to_str().to_string();
    let w = m.ctx.fonts(|f| {
        f.layout_no_wrap(text, egui::FontId::new(px, family), Color32::WHITE)
            .size()
            .x
    });
    w / s
}

fn color(c: pe::Color32) -> Color32 {
    let [r, g, b, a] = c.to_array();
    Color32::from_rgba_premultiplied(r, g, b, a)
}

fn align(a: pe::Align2) -> egui::Align2 {
    let f = |v: u8| match v {
        0 => egui::Align::Min,
        1 => egui::Align::Center,
        _ => egui::Align::Max,
    };
    egui::Align2([f(a.0[0]), f(a.0[1])])
}

fn cursor(c: pe::Cursor) -> egui::CursorIcon {
    match c {
        pe::Cursor::Default => egui::CursorIcon::Default,
        pe::Cursor::PointingHand => egui::CursorIcon::PointingHand,
        pe::Cursor::Grab => egui::CursorIcon::Grab,
        pe::Cursor::Grabbing => egui::CursorIcon::Grabbing,
        pe::Cursor::ResizeVertical => egui::CursorIcon::ResizeVertical,
        pe::Cursor::ResizeHorizontal => egui::CursorIcon::ResizeHorizontal,
        pe::Cursor::Text => egui::CursorIcon::Text,
        pe::Cursor::Crosshair => egui::CursorIcon::Crosshair,
    }
}

/// Design space to screen.
#[derive(Clone, Copy)]
struct Map {
    o: Pos2,
    s: f32,
}

impl Map {
    fn p(&self, p: pe::Pos2) -> Pos2 {
        self.o + vec2(p.x, p.y) * self.s
    }

    fn r(&self, r: pe::Rect) -> Rect {
        Rect::from_min_max(self.p(r.min), self.p(r.max))
    }

    fn d(&self, v: f32) -> f32 {
        if v.is_finite() {
            (v * self.s).clamp(0.0, 4096.0)
        } else {
            0.0
        }
    }

    fn stroke(&self, s: pe::Stroke) -> Stroke {
        Stroke::new(self.d(s.width), color(s.color))
    }

    fn back(&self, p: Pos2) -> pe::Pos2 {
        let v = (p - self.o) / self.s;
        pe::pos2(v.x, v.y)
    }
}

/// What a frame's display list asks of the window beyond its drawing.
#[derive(Default)]
struct Asks {
    tooltip: Option<String>,
    cursor: Option<egui::CursorIcon>,
    repaint: Option<f32>,
}

fn ok(p: Pos2) -> bool {
    p.x.is_finite() && p.y.is_finite()
}

/// Draws a display list (`list`) with `base` mapped by `m`; pictures go
/// to and come from `textures`.
fn paint(
    ctx: &egui::Context,
    base: &egui::Painter,
    m: Map,
    list: &[u8],
    textures: &mut HashMap<u32, egui::TextureHandle>,
    tex_name: &str,
) -> Asks {
    let mut asks = Asks::default();
    let mut clips: Vec<Rect> = vec![base.clip_rect()];
    let mut p = base.clone();
    for cmd in pe::commands(list) {
        match cmd {
            Command::RectFill {
                rect,
                rounding,
                color: c,
            } => {
                p.rect_filled(m.r(rect), rounding_of(m, rounding), color(c));
            }
            Command::RectStroke {
                rect,
                rounding,
                stroke,
            } => {
                p.rect_stroke(m.r(rect), rounding_of(m, rounding), m.stroke(stroke));
            }
            Command::Gradient {
                rect,
                horizontal,
                stops,
            } => {
                gradient(&p, m.r(rect), horizontal, stops);
            }
            Command::Mesh { vertices, indices } => {
                let n = vertices.len() as u32;
                if indices.len() % 3 != 0 || indices.iter().any(|i| i >= n) {
                    continue;
                }
                let mut mesh = egui::Mesh::default();
                mesh.vertices.reserve(vertices.len());
                for i in 0..vertices.len() {
                    let (v, c) = vertices.get(i);
                    mesh.colored_vertex(m.p(v), color(c));
                }
                mesh.indices.extend(indices.iter());
                if mesh.vertices.iter().all(|v| ok(v.pos)) {
                    p.add(Shape::mesh(mesh));
                }
            }
            Command::Line {
                stroke,
                closed,
                points,
            } => {
                let pts: Vec<Pos2> = points.iter().map(|q| m.p(q)).collect();
                if pts.len() < 2 || !pts.iter().all(|q| ok(*q)) {
                    continue;
                }
                let s = m.stroke(stroke);
                if closed {
                    p.add(Shape::closed_line(pts, s));
                } else if pts.len() == 2 {
                    p.line_segment([pts[0], pts[1]], s);
                } else {
                    p.add(Shape::line(pts, s));
                }
            }
            Command::CircleFill {
                center,
                radius,
                color: c,
            } => {
                p.circle_filled(m.p(center), m.d(radius), color(c));
            }
            Command::CircleStroke {
                center,
                radius,
                stroke,
            } => {
                p.circle_stroke(m.p(center), m.d(radius), m.stroke(stroke));
            }
            Command::Arc {
                center,
                radius,
                from,
                to,
                stroke,
            } => {
                if !(from.is_finite() && to.is_finite()) {
                    continue;
                }
                let r = m.d(radius);
                let c = m.p(center);
                let sweep = (to - from).clamp(-std::f32::consts::TAU, std::f32::consts::TAU);
                let n = ((sweep.abs() * r / 3.0).ceil() as usize).clamp(4, 256);
                let pts: Vec<Pos2> = (0..=n)
                    .map(|k| {
                        let a = from + sweep * k as f32 / n as f32;
                        c + vec2(a.cos(), a.sin()) * r
                    })
                    .collect();
                p.add(Shape::line(pts, m.stroke(stroke)));
            }
            Command::Convex {
                fill,
                stroke,
                points,
            } => {
                let pts: Vec<Pos2> = points.iter().map(|q| m.p(q)).collect();
                if pts.len() >= 3 && pts.iter().all(|q| ok(*q)) {
                    p.add(Shape::convex_polygon(pts, color(fill), m.stroke(stroke)));
                }
            }
            Command::Text {
                pos,
                size,
                color: c,
                align: a,
                family,
                text,
            } => {
                let px = m.d(size);
                if !(1.0..=512.0).contains(&px) || text.is_empty() {
                    continue;
                }
                let family = match family {
                    pe::FontFamily::Monospace => egui::FontFamily::Monospace,
                    pe::FontFamily::Proportional => egui::FontFamily::Proportional,
                };
                p.text(
                    m.p(pos),
                    align(a),
                    text,
                    egui::FontId::new(px, family),
                    color(c),
                );
            }
            Command::ImageUpload {
                id,
                width,
                height,
                rgba,
            } => {
                let img = egui::ColorImage::from_rgba_unmultiplied(
                    [width as usize, height as usize],
                    rgba,
                );
                match textures.get_mut(&id) {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => {
                        let t = ctx.load_texture(
                            format!("{tex_name}-{id}"),
                            img,
                            egui::TextureOptions::LINEAR,
                        );
                        textures.insert(id, t);
                    }
                }
            }
            Command::Image { id, rect, uv, tint } => {
                if let Some(t) = textures.get(&id) {
                    let uv = Rect::from_min_max(pos2(uv.min.x, uv.min.y), pos2(uv.max.x, uv.max.y));
                    p.image(t.id(), m.r(rect), uv, color(tint));
                }
            }
            Command::ClipPush { rect } => {
                let top = *clips.last().unwrap_or(&base.clip_rect());
                let r = top.intersect(m.r(rect));
                clips.push(r);
                p = base.with_clip_rect(r);
            }
            Command::ClipPop => {
                if clips.len() > 1 {
                    clips.pop();
                }
                p = base.with_clip_rect(*clips.last().unwrap_or(&base.clip_rect()));
            }
            Command::Tooltip { text } => asks.tooltip = Some(text.to_string()),
            Command::Cursor { cursor: c } => asks.cursor = Some(cursor(c)),
            Command::RepaintAfter { seconds } => {
                if seconds.is_finite() {
                    asks.repaint = Some(seconds.clamp(0.0, 60.0));
                }
            }
        }
    }
    asks
}

fn rounding_of(m: Map, r: pe::Rounding) -> egui::Rounding {
    egui::Rounding {
        nw: m.d(r.nw),
        ne: m.d(r.ne),
        sw: m.d(r.sw),
        se: m.d(r.se),
    }
}

/// A square gradient through its stops, as a mesh.
fn gradient(p: &egui::Painter, r: Rect, horizontal: bool, stops: pe::Stops<'_>) {
    let mut v: Vec<(f32, Color32)> = stops
        .iter()
        .filter(|(t, _)| t.is_finite())
        .map(|(t, c)| (t.clamp(0.0, 1.0), color(c)))
        .collect();
    if v.is_empty() || !ok(r.min) || !ok(r.max) {
        return;
    }
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    if v[0].0 > 0.0 {
        v.insert(0, (0.0, v[0].1));
    }
    if v[v.len() - 1].0 < 1.0 {
        v.push((1.0, v[v.len() - 1].1));
    }
    let mut mesh = egui::Mesh::default();
    for (t, c) in &v {
        let (a, b) = if horizontal {
            let x = r.left() + r.width() * t;
            (pos2(x, r.top()), pos2(x, r.bottom()))
        } else {
            let y = r.top() + r.height() * t;
            (pos2(r.left(), y), pos2(r.right(), y))
        };
        mesh.colored_vertex(a, *c);
        mesh.colored_vertex(b, *c);
    }
    for k in 0..(v.len() as u32 - 1) {
        let i = k * 2;
        mesh.add_triangle(i, i + 1, i + 3);
        mesh.add_triangle(i, i + 3, i + 2);
    }
    p.add(Shape::mesh(mesh));
}

/// Draws copy `key`'s own panel in the room left in `ui` and returns its
/// gestures. Empty (and nothing drawn) when it has no working panel;
/// check [`showing`] first.
pub fn show(ui: &mut egui::Ui, key: &str, inst: &Arc<Instance>, bypassed: bool) -> Vec<Edit> {
    let ctx = ui.ctx().clone();
    let pass = ctx.cumulative_pass_nr();
    EDS.with(|e| {
        let mut eds = e.borrow_mut();
        // Panels not drawn for a while (their window closed) let go of
        // their editor and pictures.
        eds.retain(|_, e| e.used == 0 || pass.saturating_sub(e.used) < 600);
        ensure(&mut eds, key, inst);
        let Some(ed) = eds.get_mut(key) else {
            return Vec::new();
        };
        ed.used = pass.max(1);
        draw(ui, &ctx, key, inst, ed, bypassed)
    })
}

fn draw(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    key: &str,
    inst: &Arc<Instance>,
    ed: &mut Ed,
    bypassed: bool,
) -> Vec<Edit> {
    let mut edits = Vec::new();
    if ed.failed.is_some() || ed.handle.is_none() {
        return edits;
    }
    let (w, h) = (ed.size.width, ed.size.height);
    let avail = ui.available_size().max(vec2(80.0, 40.0));
    let (rect, resp) = ui.allocate_exact_size(avail, Sense::click_and_drag());
    let s = (rect.width() / w).min(rect.height() / h).max(0.01);
    let area = Rect::from_center_size(rect.center(), vec2(w * s, h * s));
    let m = Map { o: area.min, s };

    // Input, in the design space.
    let speed = ctx.options(|o| o.line_scroll_speed).max(1.0);
    let (ptr, pressed, released, down, double, mods, delta, scroll, time) = ui.input(|i| {
        (
            i.pointer.latest_pos(),
            i.pointer.primary_pressed(),
            i.pointer.primary_released(),
            i.pointer.primary_down(),
            i.pointer
                .button_double_clicked(egui::PointerButton::Primary),
            i.modifiers,
            i.pointer.delta(),
            i.raw_scroll_delta,
            i.time,
        )
    });
    let over = resp.hovered() && ptr.is_some_and(|p| area.contains(p));
    if pressed && over {
        ed.tracking = true;
        ed.press = ptr.map(|p| m.back(p));
    }
    let mine = ed.tracking;
    let mut flags = 0u32;
    let mut set = |b: u32, on: bool| {
        if on {
            flags |= b;
        }
    };
    set(abi::INPUT_HOVER, over);
    set(abi::INPUT_DOWN, mine && down);
    set(abi::INPUT_PRESSED, mine && pressed);
    set(abi::INPUT_RELEASED, mine && released);
    set(abi::INPUT_DOUBLE_CLICKED, mine && double);
    set(
        abi::INPUT_SECONDARY_CLICKED,
        over && resp.secondary_clicked(),
    );
    set(abi::INPUT_SHIFT, mods.shift);
    set(abi::INPUT_CTRL, mods.ctrl);
    set(abi::INPUT_ALT, mods.alt);
    set(abi::INPUT_COMMAND, mods.command);
    set(abi::INPUT_BYPASSED, bypassed);
    set(abi::INPUT_HAS_PRESS, ed.press.is_some());
    let at = ptr.map(|p| m.back(p)).unwrap_or_default();
    let press = ed.press.unwrap_or_default();
    let drag = if mine && down { delta / s } else { Vec2::ZERO };
    let mut wheel = if over { scroll / speed } else { Vec2::ZERO };
    if mods.shift && wheel.y == 0.0 {
        // egui turns a shifted wheel sideways; knobs want it as it was.
        wheel.y = wheel.x;
    }

    // Every value now, in its own units.
    ed.values.clear();
    for p in inst.params() {
        let n = inst.value(p.id).unwrap_or_else(|| p.default_normalized());
        ed.values.push(p.plain(n));
    }
    let host = Measure {
        ctx: ctx.clone(),
        scale: s,
    };
    let input = abi::EditorInput {
        size: 0,
        flags,
        pointer_x: at.x,
        pointer_y: at.y,
        press_x: press.x,
        press_y: press.y,
        drag_x: drag.x,
        drag_y: drag.y,
        wheel_x: wheel.x,
        wheel_y: wheel.y,
        scale: s,
        time,
        values: ed.values.as_ptr(),
        value_count: ed.values.len() as u32,
        host: &host as *const Measure as *mut c_void,
        measure_text: Some(measure),
    };
    if mine && released {
        ed.tracking = false;
    }
    let painter = ui.painter_at(rect);
    let tex_name = format!("native-panel-{key}");
    let Some(handle) = ed.handle.as_mut() else {
        return edits;
    };
    let asks = match handle.draw(&input) {
        Ok(frame) => {
            for e in frame.edits {
                let Some(p) = inst.lib.info().param(e.id) else {
                    if e.kind == abi::EDIT_BYPASS {
                        edits.push(Edit::Bypass(e.value >= 0.5));
                    }
                    continue;
                };
                match e.kind {
                    abi::EDIT_BEGIN => {
                        if !ed.open.contains(&e.id) {
                            ed.open.push(e.id);
                        }
                        edits.push(Edit::Begin(e.id));
                    }
                    abi::EDIT_SET if e.value.is_finite() => {
                        edits.push(Edit::Set(e.id, p.normalize(e.value)));
                    }
                    abi::EDIT_END => {
                        ed.open.retain(|x| *x != e.id);
                        edits.push(Edit::End(e.id));
                    }
                    abi::EDIT_BYPASS => edits.push(Edit::Bypass(e.value >= 0.5)),
                    _ => {}
                }
            }
            paint(
                ctx,
                &painter,
                m,
                frame.commands,
                &mut ed.textures,
                &tex_name,
            )
        }
        Err(why) => {
            af2_engine::health::log(&format!(
                "native plug-in {} panel stopped: {why}",
                inst.lib.info().name
            ));
            ed.failed = Some(why);
            ed.textures.clear();
            ctx.request_repaint();
            Asks::default()
        }
    };
    // A gesture the plug-in left open ends with the press.
    if !ed.tracking && !ed.open.is_empty() && !down {
        for id in std::mem::take(&mut ed.open) {
            edits.push(Edit::End(id));
        }
    }
    if let Some(c) = asks.cursor {
        if over || mine {
            ctx.set_cursor_icon(c);
        }
    }
    if let Some(secs) = asks.repaint {
        ctx.request_repaint_after(std::time::Duration::from_secs_f32(secs));
    }
    if let Some(t) = asks.tooltip {
        if over && !down {
            resp.on_hover_text(t);
        }
    }
    edits
}

/// Forgets copy `key`'s panel (its slot went away).
#[allow(dead_code)]
pub fn forget(key: &str) {
    EDS.with(|e| e.borrow_mut().remove(key));
    set_generic(key, false);
}
