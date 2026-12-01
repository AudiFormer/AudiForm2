// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Four-corner (and T) dragging: where a vertical divider between panels
//! meets a horizontal one, grabbing the meeting point moves both at once,
//! in every direction, as Audiform did. Where dividers end on both sides of
//! a vertical one at about the same height, the grab takes them all; each
//! still moves alone when grabbed away from the meeting point (the layouts
//! are built columns first so that every column's dividers are its own).

use egui::{CursorIcon, Pos2, Rect, Sense, Vec2};
use egui_dock::{DockState, Node, NodeIndex};

/// How near the meeting point the pointer must be, in points.
const GRAB: f32 = 7.0;

/// The least a panel is made by a divider, in points: its tab bar and a
/// strip under it. The dock's dividers use it too (`Style::separator.extra`),
/// so no panel's floor holds another panel up.
pub const PANEL_MIN: f32 = 40.0;

/// A divider: the split node it belongs to, whether it is vertical (a
/// left/right split), and its line.
#[derive(Clone, Copy, Debug)]
struct Divider {
    node: usize,
    vertical: bool,
    at: f32,
    from: f32,
    to: f32,
}

fn dividers<T>(dock: &DockState<T>) -> Vec<Divider> {
    let mut out = Vec::new();
    for (i, node) in dock.main_surface().iter().enumerate() {
        match node {
            Node::Horizontal { rect, fraction } => out.push(Divider {
                node: i,
                vertical: true,
                at: rect.left() + rect.width() * fraction,
                from: rect.top(),
                to: rect.bottom(),
            }),
            Node::Vertical { rect, fraction } => out.push(Divider {
                node: i,
                vertical: false,
                at: rect.top() + rect.height() * fraction,
                from: rect.left(),
                to: rect.right(),
            }),
            _ => {}
        }
    }
    out
}

/// Where vertical divider `v` meets horizontal divider `h`, if they do
/// (a cross, or a T where one ends on the other).
fn meeting(v: &Divider, h: &Divider) -> Option<Pos2> {
    let x_ok = v.at >= h.from - GRAB && v.at <= h.to + GRAB;
    let y_ok = h.at >= v.from - GRAB && h.at <= v.to + GRAB;
    (x_ok && y_ok).then(|| Pos2::new(v.at, h.at))
}

/// All the meeting points, with the two split nodes at each.
fn junctions<T>(dock: &DockState<T>) -> Vec<(Pos2, usize, usize)> {
    let d = dividers(dock);
    let mut out = Vec::new();
    for v in d.iter().filter(|d| d.vertical) {
        for h in d.iter().filter(|d| !d.vertical) {
            if let Some(p) = meeting(v, h) {
                out.push((p, v.node, h.node));
            }
        }
    }
    out
}

fn split_rect<T>(dock: &DockState<T>, i: usize) -> Option<Rect> {
    dock.main_surface().iter().nth(i).and_then(|n| n.rect())
}

/// Moves split `i`'s divider by `by` points along its `span` (the split's
/// width or height), keeping `PANEL_MIN` on each side as the dock does.
fn nudge<T>(dock: &mut DockState<T>, i: usize, by: f32, span: f32) {
    if let Node::Horizontal { fraction, .. } | Node::Vertical { fraction, .. } =
        &mut dock.main_surface_mut()[NodeIndex(i)]
    {
        let min = (PANEL_MIN / span).min(0.5);
        *fraction = (*fraction + by / span).clamp(min, 1.0 - min);
    }
}

/// The dividers to move for a grab at junction `k` of `list`: every
/// vertical and horizontal one meeting there, including those of another
/// junction at (nearly) the same point, as when a divider ends on each side
/// of a vertical one at the same height. Verticals, then horizontals.
fn grabbed(list: &[(Pos2, usize, usize)], k: usize) -> (Vec<usize>, Vec<usize>) {
    let at = list[k].0;
    let (mut vs, mut hs) = (Vec::new(), Vec::new());
    for (p, v, h) in list {
        if (p.x - at.x).abs() <= GRAB && (p.y - at.y).abs() <= GRAB {
            if !vs.contains(v) {
                vs.push(*v);
            }
            if !hs.contains(h) {
                hs.push(*h);
            }
        }
    }
    (vs, hs)
}

/// Call right after the dock is shown, inside the same `Ui`.
pub fn corners<T>(ui: &mut egui::Ui, dock: &mut DockState<T>) {
    let mem = egui::Id::new("af2-corner-drag");
    let held: Option<(Vec<usize>, Vec<usize>)> = ui.memory(|m| m.data.get_temp(mem));
    let list = junctions(dock);
    for (k, (p, v, h)) in list.iter().enumerate() {
        let area = Rect::from_center_size(*p, Vec2::splat(GRAB * 2.0));
        let resp = ui.interact(area, mem.with(("corner", *v, *h, k)), Sense::drag());
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::Move);
        }
        if resp.drag_started() {
            let g = grabbed(&list, k);
            ui.memory_mut(|m| m.data.insert_temp(mem, g));
        }
    }
    // Move the dividers of the held meeting point by the pointer's motion.
    if let Some((vs, hs)) = held {
        let down = ui.input(|i| i.pointer.primary_down());
        if !down {
            ui.memory_mut(|m| m.data.remove::<(Vec<usize>, Vec<usize>)>(mem));
            return;
        }
        ui.ctx().set_cursor_icon(CursorIcon::Move);
        let d = ui.input(|i| i.pointer.delta());
        for v in vs {
            match split_rect(dock, v) {
                Some(r) if d.x != 0.0 && r.width() > 1.0 => nudge(dock, v, d.x, r.width()),
                _ => {}
            }
        }
        for h in hs {
            match split_rect(dock, h) {
                Some(r) if d.y != 0.0 && r.height() > 1.0 => nudge(dock, h, d.y, r.height()),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crosses_and_tees_meet_but_apart_lines_do_not() {
        let v = Divider {
            node: 0,
            vertical: true,
            at: 100.0,
            from: 0.0,
            to: 200.0,
        };
        let cross = Divider {
            node: 1,
            vertical: false,
            at: 50.0,
            from: 0.0,
            to: 300.0,
        };
        let tee = Divider {
            node: 2,
            vertical: false,
            at: 200.0,
            from: 0.0,
            to: 100.0,
        };
        let apart = Divider {
            node: 3,
            vertical: false,
            at: 50.0,
            from: 150.0,
            to: 300.0,
        };
        assert_eq!(meeting(&v, &cross), Some(Pos2::new(100.0, 50.0)));
        assert_eq!(meeting(&v, &tee), Some(Pos2::new(100.0, 200.0)));
        assert_eq!(meeting(&v, &apart), None);
    }

    #[test]
    fn a_grab_takes_every_divider_meeting_at_that_point() {
        // A vertical (node 0) with a divider ending on it from the left
        // (1) and one from the right (2) two points lower; another
        // junction far away.
        let list = [
            (Pos2::new(100.0, 50.0), 0, 1),
            (Pos2::new(100.0, 52.0), 0, 2),
            (Pos2::new(300.0, 50.0), 3, 4),
        ];
        assert_eq!(grabbed(&list, 0), (vec![0], vec![1, 2]));
        assert_eq!(grabbed(&list, 1), (vec![0], vec![1, 2]));
        assert_eq!(grabbed(&list, 2), (vec![3], vec![4]));
    }

    #[test]
    fn the_default_workspace_has_meeting_points() {
        let mut d = crate::workspace::Workspace::Music.build();
        // Lay it out so the split rects are real.
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                egui_dock::DockArea::new(&mut d).show_inside(ui, &mut Dummy);
            });
        });
        assert!(!junctions(&d).is_empty());
    }

    struct Dummy;
    impl egui_dock::TabViewer for Dummy {
        type Tab = crate::ui::Tab;
        fn title(&mut self, t: &mut Self::Tab) -> egui::WidgetText {
            t.title().into()
        }
        fn ui(&mut self, _: &mut egui::Ui, _: &mut Self::Tab) {}
    }
}
