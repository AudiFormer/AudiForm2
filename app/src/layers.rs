// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Unfolded layers: a track whose clips overlap (its header shows a
//! Layers key, and its right-click menu Unfold Layers) can be opened out into
//! one band per layer, the top layer at the top, so every clip is seen
//! whole and none hides another. Dragging a clip up or down into another
//! band moves it up or down the stack (which clip is heard where clips
//! overlap); sideways it moves in time as usual. Folding the track back
//! returns it to its own height.
//!
//! A clip's layer follows from the stacking order (later clips lie on
//! top): it is one above the highest layer of the clips under it that it
//! overlaps, or 0 (the bottom) over none.

use std::collections::{HashMap, HashSet};

use af2_core::{Clip, ClipId, TrackId};

use crate::i18n::tr;
use crate::overlap::{overlaps, span};
use crate::state::State;

/// The least height of a band, in points.
pub const BAND_MIN: f32 = 46.0;

/// Which tracks are unfolded, and the heights to fold them back to.
#[derive(Debug, Default, Clone)]
pub struct LayersUi {
    open: HashSet<TrackId>,
    folded_height: HashMap<TrackId, f32>,
}

/// Each clip's layer, in `clips`' order.
pub fn layers(clips: &[Clip]) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::with_capacity(clips.len());
    for (i, c) in clips.iter().enumerate() {
        let l = clips[..i]
            .iter()
            .zip(&out)
            .filter(|(u, _)| overlaps(span(u), span(c)))
            .map(|(_, &l)| l + 1)
            .max()
            .unwrap_or(0);
        out.push(l);
    }
    out
}

/// How many layers `clips` make (1 when none overlap, 0 with no clips).
pub fn count(clips: &[Clip]) -> usize {
    layers(clips).into_iter().max().map_or(0, |m| m + 1)
}

/// Moves clip `id` of `clips` up or down the stack so it lies in layer
/// `to` (or as near it as the clips it overlaps allow): over every clip
/// it overlaps in a layer under `to`, under every one in `to` or above.
/// False when its place did not change.
pub fn move_to_layer(clips: &mut Vec<Clip>, id: ClipId, to: usize) -> bool {
    let Some(i) = clips.iter().position(|c| c.id == id) else {
        return false;
    };
    let before: Vec<ClipId> = clips.iter().map(|c| c.id).collect();
    let c = clips.remove(i);
    let ls = layers(clips);
    let over: Vec<(usize, usize)> = clips
        .iter()
        .enumerate()
        .filter(|(_, u)| overlaps(span(u), span(&c)))
        .map(|(k, _)| (k, ls[k]))
        .collect();
    let at = if over.is_empty() {
        i
    } else {
        let above_low = over.iter().filter(|o| o.1 < to).map(|o| o.0 + 1).max();
        let first_high = over.iter().filter(|o| o.1 >= to).map(|o| o.0).min();
        match (above_low, first_high) {
            (Some(a), Some(h)) => a.min(h),
            (Some(a), None) => a,
            (None, Some(h)) => h,
            (None, None) => i,
        }
    };
    clips.insert(at.min(clips.len()), c);
    clips.iter().map(|c| c.id).ne(before)
}

/// Band `layer` of `n` within a row from `top`, `h` high: (top, height).
/// The top layer is the top band.
pub fn band(top: f32, h: f32, layer: usize, n: usize) -> (f32, f32) {
    let n = n.max(1);
    let bh = h / n as f32;
    let k = n - 1 - layer.min(n - 1);
    (top + k as f32 * bh, bh)
}

/// The layer of the band at `y` in a row from `top`, `h` high, of `n`.
pub fn layer_at(top: f32, h: f32, n: usize, y: f32) -> usize {
    let n = n.max(1);
    let k = (((y - top) / (h / n as f32)).floor().max(0.0) as usize).min(n - 1);
    n - 1 - k
}

/// Every unfolded track's clips: their (layer, layer count).
#[derive(Debug, Default, Clone)]
pub struct Bands(HashMap<ClipId, (usize, usize)>);

impl Bands {
    pub fn of(st: &State) -> Self {
        let mut m = HashMap::new();
        for (ti, t) in st.session.tracks.iter().enumerate() {
            if !st.unfolded(ti) {
                continue;
            }
            let ls = layers(&t.clips);
            let n = ls.iter().max().map_or(1, |m| m + 1);
            for (c, l) in t.clips.iter().zip(ls) {
                m.insert(c.id, (l, n));
            }
        }
        Bands(m)
    }

    /// Clip `id`'s part of `row`: its band on an unfolded track, else the
    /// whole row.
    pub fn row(&self, row: egui::Rect, id: ClipId) -> egui::Rect {
        match self.0.get(&id) {
            Some(&(l, n)) => {
                let (top, h) = band(row.top(), row.height(), l, n);
                egui::Rect::from_min_size(egui::pos2(row.left(), top), egui::vec2(row.width(), h))
            }
            None => row,
        }
    }
}

impl State {
    /// Whether track `ti` is unfolded into its layers (an audio track
    /// asked to, with clips).
    pub fn unfolded(&self, ti: usize) -> bool {
        self.session.tracks.get(ti).is_some_and(|t| {
            t.kind == af2_core::TrackKind::Audio
                && !t.clips.is_empty()
                && self.layers.open.contains(&t.id)
        })
    }

    /// Unfolds track `ti` into its layers, or folds it back. Unfolding
    /// makes the track tall enough for every band; folding gives it back
    /// the height it had. A view change: nothing to undo.
    pub fn toggle_layers(&mut self, ti: usize) {
        let Some(t) = self.session.tracks.get_mut(ti) else {
            return;
        };
        let id = t.id;
        if self.layers.open.remove(&id) {
            if let Some(h) = self.layers.folded_height.remove(&id) {
                t.height = h;
            }
        } else {
            self.layers.open.insert(id);
            self.layers.folded_height.insert(id, t.height);
            let n = count(&t.clips).max(1) as f32;
            t.height = t.height.max(n * BAND_MIN + 4.0).min(1200.0);
        }
        self.session_version += 1;
    }
}

/// An unfolded track's bands under its clips: a line between each, and
/// each band's name at its left ("Layer 1" the bottom).
pub fn draw_bands(p: &egui::Painter, row: egui::Rect, n: usize, th: &crate::theme::Theme) {
    let n = n.max(1);
    for l in 0..n {
        let (top, h) = band(row.top(), row.height(), l, n);
        let r = egui::Rect::from_min_size(egui::pos2(row.left(), top), egui::vec2(row.width(), h));
        if l % 2 == 1 {
            p.rect_filled(r, egui::Rounding::ZERO, crate::theme::ca(th.text, 6));
        }
        if l + 1 < n {
            // Under the band above: the line between them.
            p.line_segment(
                [r.left_top(), r.right_top()],
                egui::Stroke::new(1.0_f32, crate::theme::ca(th.grid, 200)),
            );
        }
        let name = if l + 1 == n {
            tr!("Layer {0} (top)", l + 1)
        } else {
            tr!("Layer {0}", l + 1)
        };
        p.text(
            r.left_bottom() + egui::vec2(6.0, -3.0),
            egui::Align2::LEFT_BOTTOM,
            name,
            egui::FontId::proportional(9.5),
            crate::theme::ca(th.text_dim, 200),
        );
    }
}

/// Whether track `ti`'s header has the Layers key: an audio track whose
/// clips overlap, or one unfolded already.
pub fn has_header_key(st: &State, ti: usize) -> bool {
    st.session.tracks.get(ti).is_some_and(|t| {
        t.kind == af2_core::TrackKind::Audio && (st.unfolded(ti) || count(&t.clips) >= 2)
    })
}

/// The Layers key on track `ti`'s volume and pan row,
/// when its clips overlap (or it is unfolded): a stack of bars, lit while
/// the track is unfolded. A click unfolds it or folds it back.
pub fn header_key(ui: &mut egui::Ui, st: &mut State, ti: usize, th: &crate::theme::Theme) {
    let Some(t) = st.session.tracks.get(ti) else {
        return;
    };
    if t.kind != af2_core::TrackKind::Audio {
        return;
    }
    let open = st.unfolded(ti);
    let n = count(&t.clips);
    if n < 2 && !open {
        return;
    }
    let size = egui::vec2(22.0, 17.0);
    if ui.available_width() < size.x + 2.0 {
        return;
    }
    let id = t.id;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let (r, resp) = ui.allocate_exact_size(size, egui::Sense::click());
        // Where it is, for tests.
        ui.ctx()
            .data_mut(|d| d.insert_temp(egui::Id::new(("af2-layers-key", id)), r));
        let resp = resp.on_hover_text(if open {
            tr("Fold the layers back into one row").to_string()
        } else {
            tr!("This track's clips overlap in {0} layers. Click to unfold them: every clip in a band of its own, the top layer at the top. Drag a clip up or down to change which one is heard where they overlap.", n)
        });
        let p = ui.painter();
        let fill = if open {
            crate::theme::c(th.accent)
        } else if resp.hovered() {
            crate::theme::ca(th.accent, 70)
        } else {
            crate::theme::c(th.panel_raised)
        };
        p.rect_filled(r, egui::Rounding::same(3.0), fill);
        p.rect_stroke(
            r,
            egui::Rounding::same(3.0),
            egui::Stroke::new(1.0_f32, crate::theme::ca(th.border, 220)),
        );
        // Three bars, stepped like clips stacked on each other.
        let ink = if open {
            crate::theme::readable(&[th.accent], &[th.background, th.text], crate::theme::READ_TEXT)
        } else {
            th.text
        };
        for k in 0..3 {
            let x = r.left() + 4.0 + k as f32 * 3.0;
            let bar = egui::Rect::from_min_size(
                egui::pos2(x, r.top() + 3.5 + k as f32 * 3.6),
                egui::vec2(r.width() - 14.0, 2.6),
            );
            p.rect_filled(bar, egui::Rounding::same(1.0), crate::theme::c(ink));
        }
        if resp.clicked() {
            if let Some(ti) = st.session.track_index(id) {
                st.toggle_layers(ti);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(id: ClipId, start: f64, length: f64) -> Clip {
        Clip {
            id,
            media: 1,
            name: format!("c{id}"),
            start,
            offset: 0.0,
            length,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            muted: false,
            props: Default::default(),
            ext_id: None,
        }
    }

    fn order(clips: &[Clip]) -> Vec<ClipId> {
        clips.iter().map(|c| c.id).collect()
    }

    #[test]
    fn a_clip_lies_one_above_the_highest_clip_it_covers() {
        // 1 and 2 side by side; 3 over both; 4 over 3 only; 5 alone.
        let clips = vec![
            clip(1, 0.0, 4.0),
            clip(2, 4.0, 4.0),
            clip(3, 2.0, 4.0),
            clip(4, 5.0, 2.0),
            clip(5, 20.0, 1.0),
        ];
        assert_eq!(layers(&clips), vec![0, 0, 1, 2, 0]);
        assert_eq!(count(&clips), 3);
        assert_eq!(count(&[]), 0);
    }

    #[test]
    fn moving_a_clip_to_another_layer_restacks_only_what_it_overlaps() {
        let mut clips = vec![clip(1, 0.0, 4.0), clip(2, 1.0, 2.0), clip(3, 10.0, 1.0)];
        // 2 lies on 1. Down to the bottom: under 1.
        assert!(move_to_layer(&mut clips, 2, 0));
        assert_eq!(order(&clips), vec![2, 1, 3]);
        assert_eq!(layers(&clips), vec![0, 1, 0]);
        // Already there: nothing changes.
        assert!(!move_to_layer(&mut clips, 2, 0));
        // Back up.
        assert!(move_to_layer(&mut clips, 2, 1));
        assert_eq!(layers(&clips), vec![0, 1, 0]);
        assert_eq!(order(&clips), vec![1, 2, 3]);
        // A clip overlapping nothing stays put, in layer 0.
        assert!(!move_to_layer(&mut clips, 3, 2));
    }

    #[test]
    fn three_stacked_clips_can_be_put_in_any_order() {
        let mut clips = vec![clip(1, 0.0, 4.0), clip(2, 0.0, 4.0), clip(3, 0.0, 4.0)];
        assert!(move_to_layer(&mut clips, 3, 1));
        assert_eq!(order(&clips), vec![1, 3, 2]);
        assert!(move_to_layer(&mut clips, 1, 2));
        assert_eq!(order(&clips), vec![3, 2, 1]);
        assert!(move_to_layer(&mut clips, 1, 0));
        assert_eq!(order(&clips), vec![1, 3, 2]);
    }

    #[test]
    fn a_clip_wholly_under_others_shows_no_edges() {
        // 1 lies under 2 and 3, which together cover it; 4 sticks out
        // from under 3.
        let clips = vec![
            clip(1, 1.0, 2.0),
            clip(4, 5.0, 3.0),
            clip(2, 0.0, 2.0),
            clip(3, 2.0, 4.0),
        ];
        assert!(crate::overlap::wholly_covered(&clips, 0));
        assert!(!crate::overlap::wholly_covered(&clips, 1));
        let edges = crate::overlap::hidden_edges(&clips);
        assert!(edges.iter().all(|e| e.clip != 1), "{edges:?}");
        assert!(edges.iter().any(|e| e.clip == 4 && !e.end));
        // A gap between the clips on top: not wholly covered.
        let clips = vec![clip(1, 0.0, 4.0), clip(2, 0.0, 1.0), clip(3, 2.0, 2.0)];
        assert!(!crate::overlap::wholly_covered(&clips, 0));
    }

    #[test]
    fn bands_run_from_the_top_layer_down() {
        assert_eq!(band(100.0, 90.0, 2, 3), (100.0, 30.0));
        assert_eq!(band(100.0, 90.0, 0, 3), (160.0, 30.0));
        assert_eq!(layer_at(100.0, 90.0, 3, 105.0), 2);
        assert_eq!(layer_at(100.0, 90.0, 3, 189.0), 0);
        assert_eq!(layer_at(100.0, 90.0, 3, 500.0), 0);
        assert_eq!(layer_at(100.0, 90.0, 3, 0.0), 2);
    }
}
