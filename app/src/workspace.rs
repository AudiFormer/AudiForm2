// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Workspaces: ready-made arrangements of the dockable panels.
//!
//! Music is the one the app starts with (there is no separate Default): a
//! left column running the full height (Files, then the effect rack, then
//! History), the Editor in the centre with the Mixer and Piano Roll behind
//! it and the Levels meter under it, and a right column of analysis panels
//! ending in the selection and view times (Range). The others rearrange
//! the same panels for a job. Every layout is built column by column, so
//! each column's dividers move on their own. Every workspace can be changed by dragging; the
//! changes are kept until Window > Workspace > Reset.

use std::path::Path;

use egui_dock::{DockState, Node, NodeIndex, Split, Tree};

use crate::ui::Tab;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Workspace {
    Music,
    Mixing,
    FocusedEdit,
    Mastering,
    SpokenWord,
}

impl Workspace {
    pub const ALL: [Workspace; 5] = [
        Workspace::Music,
        Workspace::Mixing,
        Workspace::FocusedEdit,
        Workspace::Mastering,
        Workspace::SpokenWord,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Workspace::Music => "Music",
            Workspace::Mixing => "Mixing",
            Workspace::FocusedEdit => "Focused Edit",
            Workspace::Mastering => "Mastering",
            Workspace::SpokenWord => "Spoken Word",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Workspace::Music => "Editor, Mixer and Piano Roll in the middle; files, effects and History on the left; Phase Wheel, Visualizer and Spectrum together on the right, with 3D Space, AI Stems and Range below; Levels under the Editor",
            Workspace::Mixing => "The Mixer up front with tall meters; files and markers on the left; the track Inspector on the right",
            Workspace::FocusedEdit => "As much room as possible for the timeline: files on the left, levels below",
            Workspace::Mastering => "Loudness statistics, spectrum and Phase Wheel on the right; the effect rack on the left",
            Workspace::SpokenWord => "For podcasts and voice work: files, markers and the effect rack on the left; Diagnostics and the live Loudness meter on the right",
        }
    }

    /// For the saved setting.
    pub fn key(self) -> &'static str {
        match self {
            Workspace::Music => "music",
            Workspace::Mixing => "mixing",
            Workspace::FocusedEdit => "focused-edit",
            Workspace::Mastering => "mastering",
            Workspace::SpokenWord => "spoken-word",
        }
    }

    /// Bumped when the built-in arrangement changes, so an arrangement
    /// saved from the old one is set aside for the new.
    pub fn version(self) -> u32 {
        match self {
            // 5: the Piano Roll sits with the Editor and Mixer.
            // 6: columns first (Levels sizes apart from Range).
            Workspace::Music => 6,
            // 4: columns first.
            _ => 4,
        }
    }

    /// The saved setting's workspace; the old "default" (and anything
    /// unknown) is Music now.
    pub fn from_key(k: &str) -> Workspace {
        Workspace::ALL
            .into_iter()
            .find(|w| w.key() == k.trim())
            .unwrap_or(Workspace::Music)
    }

    /// The arrangement, built as the window is: the left column first so
    /// it runs the full height, then the centre column (the main panel
    /// over Levels) and the right column, each split on its own. Columns
    /// first, so every column's dividers move by themselves: Levels can be
    /// made a thin strip without taking Range or the scopes with it.
    /// Fractions are the left or top part.
    pub fn build(self) -> DockState<Tab> {
        use Tab::*;
        match self {
            // The project lead's arrangement: files, effects and history
            // down the left; the Editor over Levels in the middle; the
            // scopes, then 3D Space and AI Stems, then Range down the right.
            Workspace::Music => {
                let mut d = DockState::new(vec![Editor, Mixer, PianoRoll]);
                let s = d.main_surface_mut();
                let [centre, left] = s.split_left(NodeIndex::root(), 0.215, vec![Files, Markers]);
                let [_files, rack] = s.split_below(left, 0.40, vec![Effects, Properties]);
                let [_rack, _history] = s.split_below(rack, 0.69, vec![History, Video]);
                let [centre, right] =
                    s.split_right(centre, 0.77, vec![Phase, Visualizer, Spectrum, Statistics]);
                let [_editor, _levels] = s.split_below(centre, 0.85, vec![Levels, Favorites]);
                let [_scopes, lower] = s.split_below(right, 0.41, vec![Space, AiSeparation]);
                let [_space, _range] = s.split_below(lower, 0.75, vec![Selection]);
                d
            }
            Workspace::Mixing => {
                let mut d = DockState::new(vec![Mixer, Editor, PianoRoll]);
                let s = d.main_surface_mut();
                let [centre, left] = s.split_left(NodeIndex::root(), 0.15, vec![Files]);
                let [_files, _markers] = s.split_below(left, 0.55, vec![Markers, History, Video]);
                let [centre, right] = s.split_right(centre, 0.78, vec![Effects, Properties]);
                let [_mixer, _levels] = s.split_below(centre, 0.8, vec![Levels, Favorites]);
                let [_rack, _range] = s.split_below(right, 0.8, vec![Selection]);
                d
            }
            Workspace::FocusedEdit => {
                // Range sits under the left column, so Levels runs the
                // whole width of the Editor and sizes on its own.
                let mut d = DockState::new(vec![Editor, Mixer, PianoRoll]);
                let s = d.main_surface_mut();
                let [centre, left] = s.split_left(
                    NodeIndex::root(),
                    0.13,
                    vec![Files, Markers, History, Video],
                );
                let [_files, _range] = s.split_below(left, 0.85, vec![Selection]);
                let [_editor, _levels] = s.split_below(centre, 0.88, vec![Levels, Favorites]);
                d
            }
            Workspace::Mastering => {
                let mut d = DockState::new(vec![Editor, Mixer]);
                let s = d.main_surface_mut();
                let [centre, left] =
                    s.split_left(NodeIndex::root(), 0.18, vec![Effects, Properties]);
                let [_rack, _files] = s.split_below(left, 0.62, vec![Files, History, Video]);
                let [centre, right] = s.split_right(centre, 0.72, vec![Statistics]);
                let [_editor, _levels] = s.split_below(centre, 0.8, vec![Levels, Favorites]);
                let [_stats, lower] = s.split_below(right, 0.34, vec![Spectrum]);
                let [_spec, lower] = s.split_below(lower, 0.5, vec![Phase, Visualizer]);
                let [_phase, _range] = s.split_below(lower, 0.6, vec![Selection]);
                d
            }
            Workspace::SpokenWord => {
                let mut d = DockState::new(vec![Editor, Mixer]);
                let s = d.main_surface_mut();
                let [centre, left] = s.split_left(NodeIndex::root(), 0.18, vec![Files, Markers]);
                let [_files, _rack] = s.split_below(left, 0.45, vec![Effects, History, Video]);
                let [centre, right] = s.split_right(centre, 0.74, vec![Diagnostics]);
                let [_editor, _levels] = s.split_below(centre, 0.85, vec![Levels, Favorites]);
                let [_diag, lower] = s.split_below(right, 0.47, vec![Loudness, Statistics]);
                let [_loud, _range] = s.split_below(lower, 0.72, vec![Selection]);
                d
            }
        }
    }
}

/// Puts `tab` in the same panel as `beside`, behind it (not brought to
/// the front); in a window of its own when `beside` isn't there. Nothing
/// when `tab` is already somewhere.
pub fn add_behind(d: &mut DockState<Tab>, beside: Tab, tab: Tab) {
    if d.find_tab(&tab).is_some() {
        return;
    }
    let Some((s, n, _)) = d.find_tab(&beside) else {
        d.add_window(vec![tab]);
        return;
    };
    if let egui_dock::Node::Leaf { tabs, .. } = &mut d[s][n] {
        tabs.push(tab);
    }
}

/// The file an arrangement of `w` is kept in, for built-in `version`.
pub fn layout_file(w: Workspace, version: u32) -> String {
    format!("layout3-{}-v{}.json", w.key(), version)
}

/// The arrangement of `w` kept in `dir`: the one saved for this version,
/// or else the one saved from the built-in before it, turned columns
/// first where its dividers allow (`columns_first`), so a customised
/// arrangement is carried over rather than lost. None when neither is
/// there (or can be read): the built-in is used.
pub fn read_saved(dir: &Path, w: Workspace) -> Option<DockState<Tab>> {
    let read = |v: u32| {
        std::fs::read_to_string(dir.join(layout_file(w, v)))
            .ok()
            .and_then(|s| serde_json::from_str::<DockState<Tab>>(&s).ok())
    };
    if let Some(d) = read(w.version()) {
        return Some(d);
    }
    let mut d = read(w.version().checked_sub(1)?)?;
    columns_first(&mut d);
    Some(d)
}

/// How far apart (as a fraction of the width) two vertical dividers, one
/// above and one below a horizontal one, may be and still count as one
/// line through a four-way junction.
const ALIGNED: f32 = 0.03;

/// The main area's panels as a plain tree, to rearrange.
#[derive(Clone)]
enum Shape<T> {
    Leaf(Node<T>),
    Split {
        /// Side by side (a left/right split, egui_dock's `Horizontal`).
        across: bool,
        fraction: f32,
        a: Box<Shape<T>>,
        b: Box<Shape<T>>,
    },
}

impl<T: Clone> Shape<T> {
    fn take(t: &Tree<T>, i: NodeIndex) -> Option<Shape<T>> {
        if i.0 >= t.len() {
            return None;
        }
        let split = |across: bool, fraction: f32| match (
            Shape::take(t, i.left()),
            Shape::take(t, i.right()),
        ) {
            (Some(a), Some(b)) => Some(Shape::Split {
                across,
                fraction,
                a: Box::new(a),
                b: Box::new(b),
            }),
            (one, None) | (None, one) => one,
        };
        match &t[i] {
            Node::Empty => None,
            Node::Leaf { .. } => Some(Shape::Leaf(t[i].clone())),
            Node::Horizontal { fraction, .. } => split(true, *fraction),
            Node::Vertical { fraction, .. } => split(false, *fraction),
        }
    }

    /// A row-first four-way junction (a horizontal divider with a vertical
    /// one above and one below, lined up) becomes columns first: the
    /// vertical runs through and each column's horizontal moves alone.
    /// Whether anything changed.
    fn columns_first(self) -> (Shape<T>, bool) {
        let (across, fraction, a, b) = match self {
            Shape::Leaf(_) => return (self, false),
            Shape::Split {
                across,
                fraction,
                a,
                b,
            } => (across, fraction, a, b),
        };
        let ((a, ca), (b, cb)) = (a.columns_first(), b.columns_first());
        if !across {
            if let (
                Shape::Split {
                    across: true,
                    fraction: fa,
                    a: x,
                    b: y,
                },
                Shape::Split {
                    across: true,
                    fraction: fb,
                    a: z,
                    b: w,
                },
            ) = (&a, &b)
            {
                if (fa - fb).abs() <= ALIGNED {
                    let col = |top: &Shape<T>, bottom: &Shape<T>| Shape::Split {
                        across: false,
                        fraction,
                        a: Box::new(top.clone()),
                        b: Box::new(bottom.clone()),
                    };
                    return (
                        Shape::Split {
                            across: true,
                            fraction: (fa + fb) * 0.5,
                            a: Box::new(col(x, z)),
                            b: Box::new(col(y, w)),
                        },
                        true,
                    );
                }
            }
        }
        (
            Shape::Split {
                across,
                fraction,
                a: Box::new(a),
                b: Box::new(b),
            },
            ca || cb,
        )
    }

    /// Lays this out at `i` of `t`, which holds a leaf there (`spare` is a
    /// stand-in tab for the leaves made while splitting, replaced at once).
    fn place(self, t: &mut Tree<T>, i: NodeIndex, spare: &T) {
        match self {
            Shape::Leaf(n) => t[i] = n,
            Shape::Split {
                across,
                fraction,
                a,
                b,
            } => {
                let how = if across { Split::Right } else { Split::Below };
                let [l, r] = t.split(i, how, fraction, Node::leaf_with(vec![spare.clone()]));
                a.place(t, l, spare);
                b.place(t, r, spare);
            }
        }
    }
}

/// Turns every lined-up row-first junction of the main area columns first
/// (see `Shape::columns_first`), keeping every panel, its tabs and the
/// sizes. Floating windows are left alone. Whether anything changed.
pub fn columns_first<T: Clone>(d: &mut DockState<T>) -> bool {
    let t = d.main_surface();
    let (Some(shape), Some(spare)) = (Shape::take(t, NodeIndex::root()), t.tabs().next().cloned())
    else {
        return false;
    };
    let (shape, changed) = shape.columns_first();
    if !changed {
        return false;
    }
    let mut fresh = Tree::new(vec![spare.clone()]);
    shape.place(&mut fresh, NodeIndex::root(), &spare);
    // The old focus pointed into the old tree.
    fresh.set_focused_node(NodeIndex(usize::MAX));
    *d.main_surface_mut() = fresh;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_workspace_builds_and_has_the_editor_and_levels() {
        for w in Workspace::ALL {
            let d = w.build();
            assert!(d.find_tab(&Tab::Editor).is_some(), "{}", w.name());
            assert!(d.find_tab(&Tab::Levels).is_some(), "{}", w.name());
            assert_eq!(Workspace::from_key(w.key()), w);
        }
        assert_eq!(Workspace::from_key("nope"), Workspace::Music);
        assert_eq!(Workspace::from_key("default"), Workspace::Music);
    }

    #[test]
    fn music_groups_the_scopes_and_gives_space_and_stems_their_own_panels() {
        let d = Workspace::Music.build();
        let node = |t: Tab| d.find_tab(&t).map(|(s, n, _)| (s, n)).unwrap();
        assert_eq!(node(Tab::Phase), node(Tab::Visualizer));
        assert_eq!(node(Tab::Phase), node(Tab::Spectrum));
        assert_ne!(node(Tab::Space), node(Tab::Phase));
        assert_ne!(node(Tab::AiSeparation), node(Tab::Phase));
    }

    #[test]
    fn favorites_sit_behind_levels_in_every_workspace() {
        for w in Workspace::ALL {
            let d = w.build();
            let f = d.find_tab(&Tab::Favorites).map(|(s, n, _)| (s, n));
            assert_eq!(
                f,
                d.find_tab(&Tab::Levels).map(|(s, n, _)| (s, n)),
                "{}",
                w.name()
            );
        }
    }

    #[test]
    fn video_sits_behind_history_in_every_workspace() {
        for w in Workspace::ALL {
            let d = w.build();
            let (vs, vn, _) = d.find_tab(&Tab::Video).expect("video");
            let (hs, hn, _) = d.find_tab(&Tab::History).expect("history");
            assert_eq!((vs, vn), (hs, hn), "{}", w.name());
            // Behind: never the tab in front.
            if let egui_dock::Node::Leaf { tabs, active, .. } = &d[hs][hn] {
                assert_ne!(tabs[active.0], Tab::Video, "{}", w.name());
                assert_eq!(tabs.last(), Some(&Tab::Video), "{}", w.name());
            }
        }
        // An arrangement saved before: added once, behind History.
        let mut old = DockState::new(vec![Tab::Editor]);
        let s = old.main_surface_mut();
        let _ = s.split_left(NodeIndex::root(), 0.2, vec![Tab::History]);
        add_behind(&mut old, Tab::History, Tab::Video);
        add_behind(&mut old, Tab::History, Tab::Video);
        let (s, n, _) = old.find_tab(&Tab::Video).unwrap();
        assert_eq!(
            Some((s, n)),
            old.find_tab(&Tab::History).map(|(s, n, _)| (s, n))
        );
    }

    #[test]
    fn the_spoken_word_tools_stay_out_of_the_other_layouts() {
        for w in Workspace::ALL {
            let d = w.build();
            let has =
                d.find_tab(&Tab::Diagnostics).is_some() && d.find_tab(&Tab::Loudness).is_some();
            assert_eq!(has, w == Workspace::SpokenWord, "{}", w.name());
        }
    }

    #[test]
    fn music_shows_every_main_panel_and_the_piano_roll_beside_the_editor() {
        let d = Workspace::Music.build();
        let node = |t: Tab| d.find_tab(&t).map(|(s, n, _)| (s, n)).unwrap();
        assert_eq!(node(Tab::PianoRoll), node(Tab::Editor));
        assert_eq!(node(Tab::Mixer), node(Tab::Editor));
        for t in [
            Tab::Files,
            Tab::Markers,
            Tab::Properties,
            Tab::Effects,
            Tab::AiSeparation,
            Tab::History,
            Tab::Mixer,
            Tab::Selection,
            Tab::Phase,
            Tab::Visualizer,
            Tab::Spectrum,
            Tab::Statistics,
            Tab::Space,
        ] {
            assert!(d.find_tab(&t).is_some(), "{t:?}");
        }
    }

    // ------------------------------------------------ laid out, as shown

    use egui::{Event, Pos2, Rect};

    struct Blank;
    impl egui_dock::TabViewer for Blank {
        type Tab = Tab;
        fn title(&mut self, t: &mut Tab) -> egui::WidgetText {
            t.title().into()
        }
        fn ui(&mut self, _: &mut egui::Ui, _: &mut Tab) {}
    }

    /// A dock in a 1600 x 900 window, shown frame by frame as the app
    /// shows it (its divider floor, then the corner grabs).
    struct Shown {
        ctx: egui::Context,
        dock: DockState<Tab>,
    }

    impl Shown {
        fn new(dock: DockState<Tab>) -> Shown {
            let mut s = Shown {
                ctx: egui::Context::default(),
                dock,
            };
            s.frame(vec![]);
            s.frame(vec![]);
            s
        }

        fn frame(&mut self, events: Vec<Event>) {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1600.0, 900.0))),
                events,
                ..Default::default()
            };
            let dock = &mut self.dock;
            let _ = self.ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::none())
                    .show(ctx, |ui| {
                        let mut style = egui_dock::Style::from_egui(ui.style());
                        style.separator.width = 6.0;
                        style.separator.extra = crate::corners::PANEL_MIN;
                        egui_dock::DockArea::new(dock)
                            .style(style)
                            .show_inside(ui, &mut Blank);
                        crate::corners::corners(ui, dock);
                    });
            });
        }

        /// A pointer drag from `from` by `by`, a few points at a time.
        fn drag(&mut self, from: Pos2, by: egui::Vec2) {
            let press = |pos, pressed| Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            self.frame(vec![Event::PointerMoved(from)]);
            self.frame(vec![press(from, true)]);
            let steps = 20;
            for k in 1..=steps {
                let p = from + by * (k as f32 / steps as f32);
                self.frame(vec![Event::PointerMoved(p)]);
            }
            self.frame(vec![press(from + by, false)]);
            self.frame(vec![]);
        }

        fn rect(&self, t: Tab) -> Rect {
            let (s, n, _) = self.dock.find_tab(&t).unwrap();
            self.dock[s][n].rect().unwrap()
        }
    }

    /// The split holding `t`'s panel.
    fn parent_of(d: &DockState<Tab>, t: Tab) -> NodeIndex {
        let (_, n, _) = d.find_tab(&t).unwrap();
        n.parent().unwrap()
    }

    /// The horizontal divider just above Levels, halfway along it.
    fn levels_divider(s: &Shown) -> Pos2 {
        let r = s.rect(Tab::Levels);
        Pos2::new(r.center().x, r.top() - 3.0)
    }

    #[test]
    fn levels_drags_down_to_a_strip_without_moving_range_or_the_right_column() {
        for w in Workspace::ALL {
            let mut s = Shown::new(w.build());
            let range = s.rect(Tab::Selection);
            let levels = s.rect(Tab::Levels).expand(1.0);
            let others: Vec<(Tab, Rect)> = [
                Tab::Files,
                Tab::Phase,
                Tab::Effects,
                Tab::Diagnostics,
                Tab::Space,
            ]
            .into_iter()
            .filter(|t| s.dock.find_tab(t).is_some())
            .map(|t| (t, s.rect(t)))
            .filter(|(_, r)| !r.intersects(levels))
            .collect();
            let before = s.rect(Tab::Levels);
            // Far further than it can go: it stops at the floor.
            s.drag(levels_divider(&s), egui::vec2(0.0, 600.0));
            let after = s.rect(Tab::Levels);
            assert!(
                after.height() <= crate::corners::PANEL_MIN + 2.0,
                "{}: Levels {} -> {}",
                w.name(),
                before.height(),
                after.height()
            );
            assert!(
                after.height() >= crate::corners::PANEL_MIN - 8.0,
                "{}",
                w.name()
            );
            assert_eq!(s.rect(Tab::Selection), range, "{}: Range moved", w.name());
            for (t, r) in others {
                assert_eq!(s.rect(t), r, "{}: {t:?} moved", w.name());
            }
            // And back up.
            s.drag(levels_divider(&s), egui::vec2(0.0, -200.0));
            assert!(s.rect(Tab::Levels).height() > 150.0, "{}", w.name());
            assert_eq!(s.rect(Tab::Selection), range, "{}", w.name());
        }
    }

    #[test]
    fn levels_and_range_never_share_a_divider() {
        for w in Workspace::ALL {
            let d = w.build();
            let lv = parent_of(&d, Tab::Levels);
            // Levels' split holds the main panel above it, not Range.
            assert!(
                matches!(d.main_surface()[lv], Node::Vertical { .. }),
                "{}",
                w.name()
            );
            let (_, rn, _) = d.find_tab(&Tab::Selection).unwrap();
            let mut n = rn;
            while let Some(p) = n.parent() {
                assert_ne!(p, lv, "{}: Range shares Levels' split", w.name());
                n = p;
            }
        }
    }

    #[test]
    fn a_corner_drag_moves_both_dividers_it_joins() {
        let mut s = Shown::new(Workspace::Music.build());
        let lv = s.rect(Tab::Levels);
        let ed = s.rect(Tab::Editor);
        let range = s.rect(Tab::Selection);
        // Where the Editor/Levels divider meets the one right of them.
        let corner = Pos2::new(ed.right() + 3.0, lv.top() - 3.0);
        s.drag(corner, egui::vec2(-40.0, 50.0));
        let (lv2, ed2) = (s.rect(Tab::Levels), s.rect(Tab::Editor));
        assert!(
            (lv2.height() - (lv.height() - 50.0)).abs() < 3.0,
            "{lv:?} {lv2:?}"
        );
        assert!(
            (ed2.width() - (ed.width() - 40.0)).abs() < 3.0,
            "{ed:?} {ed2:?}"
        );
        // Range's top divider meets there too (from the other side), so
        // it comes along: wider, and its top 50 points lower.
        let r2 = s.rect(Tab::Selection);
        assert!(
            (r2.top() - (range.top() + 50.0)).abs() < 3.0,
            "{range:?} {r2:?}"
        );
        assert!((r2.width() - (range.width() + 40.0)).abs() < 3.0);
    }

    #[test]
    fn each_divider_segment_beside_a_corner_moves_alone() {
        let mut s = Shown::new(Workspace::Music.build());
        let (lv, range, ed) = (
            s.rect(Tab::Levels),
            s.rect(Tab::Selection),
            s.rect(Tab::Editor),
        );
        // Range's top divider, grabbed away from the corner: Levels and
        // the Editor stay.
        s.drag(
            Pos2::new(range.center().x, range.top() - 3.0),
            egui::vec2(0.0, -60.0),
        );
        let r2 = s.rect(Tab::Selection);
        assert!(
            (r2.height() - (range.height() + 60.0)).abs() < 8.0,
            "{range:?} {r2:?}"
        );
        assert_eq!(s.rect(Tab::Levels), lv);
        assert_eq!(s.rect(Tab::Editor), ed);
        // The vertical divider, grabbed between the corners: only widths.
        let mid = Pos2::new(ed.right() + 3.0, ed.center().y);
        s.drag(mid, egui::vec2(30.0, 0.0));
        assert!((s.rect(Tab::Editor).width() - (ed.width() + 30.0)).abs() < 8.0);
        assert_eq!(s.rect(Tab::Levels).height(), lv.height());
        assert!((s.rect(Tab::Selection).height() - (range.height() + 60.0)).abs() < 8.0);
    }

    // ------------------------------------------------ saved arrangements

    /// Music as built before version 6: Levels and Range in one row under
    /// the Editor and the right column, sharing one divider.
    fn old_music() -> DockState<Tab> {
        use Tab::*;
        let mut d = DockState::new(vec![Editor, Mixer, PianoRoll]);
        let s = d.main_surface_mut();
        let [centre, left] = s.split_left(NodeIndex::root(), 0.215, vec![Files, Markers]);
        let [_files, rack] = s.split_below(left, 0.40, vec![Effects, Properties]);
        let [_rack, _history] = s.split_below(rack, 0.69, vec![History, Video]);
        let [centre, bottom] = s.split_below(centre, 0.85, vec![Levels, Favorites]);
        let [_levels, _range] = s.split_right(bottom, 0.76, vec![Selection]);
        let [_editor, right] =
            s.split_right(centre, 0.77, vec![Phase, Visualizer, Spectrum, Statistics]);
        let [_scopes, _lower] = s.split_below(right, 0.48, vec![Space, AiSeparation]);
        d
    }

    /// An empty folder of this test profile's own.
    fn scratch(name: &str) -> std::path::PathBuf {
        let d = crate::state::data_dir().join(format!("layouts-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn tabs(d: &DockState<Tab>) -> Vec<Tab> {
        let mut v: Vec<Tab> = d.iter_all_tabs().map(|(_, t)| *t).collect();
        v.sort_by_key(|t| format!("{t:?}"));
        v
    }

    fn panel(d: &DockState<Tab>, t: Tab) -> Option<(egui_dock::SurfaceIndex, NodeIndex)> {
        d.find_tab(&t).map(|(s, n, _)| (s, n))
    }

    #[test]
    fn every_built_in_layout_saves_and_loads() {
        let dir = scratch("roundtrip");
        for w in Workspace::ALL {
            // As the app saves it: after it has been shown (an arrangement
            // never laid out has no sizes to write).
            let d = Shown::new(w.build()).dock;
            let json = serde_json::to_string(&d).unwrap();
            std::fs::write(dir.join(layout_file(w, w.version())), json).unwrap();
            let back = read_saved(&dir, w).unwrap_or_else(|| panic!("{}", w.name()));
            assert_eq!(tabs(&back), tabs(&d), "{}", w.name());
            assert_eq!(back.main_surface().len(), d.main_surface().len());
            // Shows without trouble.
            let s = Shown::new(back);
            assert!(s.rect(Tab::Editor).width() > 300.0, "{}", w.name());
        }
        // Nothing saved: the built-in.
        assert!(read_saved(&scratch("empty"), Workspace::Mastering).is_none());
    }

    #[test]
    fn an_arrangement_saved_before_comes_over_columns_first() {
        let dir = scratch("migrate");
        let mut old = old_music();
        // A customisation to keep: Statistics moved behind Levels, and the
        // Levels height changed (node 2 is the centre's top/bottom split).
        let (s, n, t) = old.find_tab(&Tab::Statistics).unwrap();
        old.remove_tab((s, n, t));
        add_behind(&mut old, Tab::Levels, Tab::Statistics);
        assert!(matches!(
            old.main_surface()[NodeIndex(2)],
            Node::Vertical { .. }
        ));
        if let Node::Vertical { fraction, .. } = &mut old.main_surface_mut()[NodeIndex(2)] {
            *fraction = 0.7;
        }
        let old = Shown::new(old).dock;
        let json = serde_json::to_string(&old).unwrap();
        std::fs::write(dir.join(layout_file(Workspace::Music, 5)), json).unwrap();

        let d = read_saved(&dir, Workspace::Music).expect("carried over");
        assert_eq!(tabs(&d), tabs(&old));
        assert_eq!(panel(&d, Tab::Statistics), panel(&d, Tab::Levels));
        // Levels' divider is its own now, where the user left it.
        let lv = parent_of(&d, Tab::Levels);
        assert!(matches!(
            d.main_surface()[lv],
            Node::Vertical { fraction, .. } if (fraction - 0.7).abs() < 1e-6
        ));
        // And it looks as it did (the two vertical dividers, a point
        // apart in fraction, meet halfway).
        let mut shown = Shown::new(d);
        let before = Shown::new(old);
        for t in [
            Tab::Editor,
            Tab::Levels,
            Tab::Selection,
            Tab::Phase,
            Tab::Space,
            Tab::Files,
        ] {
            let (a, b) = (before.rect(t), shown.rect(t));
            assert!(
                (a.min - b.min).length() < 12.0 && (a.max - b.max).length() < 12.0,
                "{t:?}: {a:?} vs {b:?}"
            );
        }
        let range = shown.rect(Tab::Selection);
        shown.drag(levels_divider(&shown), egui::vec2(0.0, 300.0));
        assert!(shown.rect(Tab::Levels).height() <= crate::corners::PANEL_MIN + 2.0);
        assert_eq!(shown.rect(Tab::Selection), range);

        // Once saved under this version, that file is the one read.
        std::fs::write(
            dir.join(layout_file(Workspace::Music, Workspace::Music.version())),
            serde_json::to_string(&Shown::new(Workspace::Music.build()).dock).unwrap(),
        )
        .unwrap();
        let d = read_saved(&dir, Workspace::Music).unwrap();
        assert_ne!(panel(&d, Tab::Statistics), panel(&d, Tab::Levels));
    }

    #[test]
    fn dividers_that_do_not_line_up_are_left_as_they_were() {
        let mut old = old_music();
        // The Levels|Range divider well away from the Editor|right one.
        let lr = parent_of(&old, Tab::Levels);
        if let Node::Horizontal { fraction, .. } = &mut old.main_surface_mut()[lr] {
            *fraction = 0.5;
        }
        let before = serde_json::to_string(&old).unwrap();
        assert!(!columns_first(&mut old));
        assert_eq!(serde_json::to_string(&old).unwrap(), before);
        // The new built-ins have nothing to turn.
        for w in Workspace::ALL {
            assert!(!columns_first(&mut w.build()), "{}", w.name());
        }
    }
}
