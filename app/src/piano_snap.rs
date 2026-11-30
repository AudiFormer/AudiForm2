// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Piano Roll's snap: where drawn, moved, stretched and pasted notes
//! land. The magnet button's list offers Main (the session's own Snapping
//! switch: on, the lines in view; off, none), Line (the grid lines in view,
//! finer as you zoom in), Cell (the start of the grid cell under the
//! pointer), fixed steps from a sixth of a step (a 1/16 note) to a bar,
//! and Events (the starts and ends of the other notes). Hold Alt while
//! drawing or dragging to place freely; letting go of Alt mid-drag snaps
//! again. Ctrl+G over the roll steps through the common values (with
//! Shift, back). The choice is kept in Preferences as piano_snap.

use serde::{Deserialize, Serialize};

/// The finest gap between grid lines Line keeps, in points.
pub const LINE_PX: f32 = 12.0;
/// How near (in points) another note's edge pulls with Events.
pub const EVENT_PX: f32 = 14.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Snap {
    /// Follows the session's Snapping switch (the Multitrack's magnet).
    Main,
    /// The grid lines in view, finer as you zoom in.
    Line,
    /// The start of the grid cell under the pointer (lines in view).
    Cell,
    /// None: notes go where they are put.
    Off,
    SixthStep,
    QuarterStep,
    ThirdStep,
    HalfStep,
    /// A 1/16 note.
    #[default]
    Step,
    SixthBeat,
    QuarterBeat,
    ThirdBeat,
    HalfBeat,
    Beat,
    Bar,
    /// The other notes' starts and ends.
    Events,
}

/// What a snap value is resolved against: the zoom, the meter where the
/// clip starts and the session's Snapping switch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapCtx {
    /// Points per quarter note.
    pub zoom: f32,
    /// The meter's beat, in quarter notes (1 in 4/4, 0.5 in 6/8).
    pub beat: f64,
    /// A bar, in quarter notes.
    pub bar: f64,
    /// The session's Snapping switch (what Main follows).
    pub main_on: bool,
}

impl Default for SnapCtx {
    fn default() -> Self {
        SnapCtx {
            zoom: 80.0,
            beat: 1.0,
            bar: 4.0,
            main_on: true,
        }
    }
}

impl Snap {
    /// The list as the menu shows it: `None` is a separator.
    pub const MENU: [Option<Snap>; 18] = [
        Some(Snap::Main),
        Some(Snap::Line),
        Some(Snap::Cell),
        None,
        Some(Snap::Off),
        Some(Snap::SixthStep),
        Some(Snap::QuarterStep),
        Some(Snap::ThirdStep),
        Some(Snap::HalfStep),
        Some(Snap::Step),
        Some(Snap::SixthBeat),
        Some(Snap::QuarterBeat),
        Some(Snap::ThirdBeat),
        Some(Snap::HalfBeat),
        Some(Snap::Beat),
        Some(Snap::Bar),
        None,
        Some(Snap::Events),
    ];

    /// What Ctrl+G steps through.
    pub const CYCLE: [Snap; 8] = [
        Snap::Line,
        Snap::Step,
        Snap::HalfBeat,
        Snap::ThirdBeat,
        Snap::Beat,
        Snap::Bar,
        Snap::Events,
        Snap::Off,
    ];

    /// The next (or, `back`, the previous) of [`Snap::CYCLE`]; a value
    /// outside it goes to the first.
    pub fn cycled(self, back: bool) -> Snap {
        let n = Snap::CYCLE.len();
        match Snap::CYCLE.iter().position(|&s| s == self) {
            Some(k) if back => Snap::CYCLE[(k + n - 1) % n],
            Some(k) => Snap::CYCLE[(k + 1) % n],
            None => Snap::CYCLE[0],
        }
    }

    /// Its name in the menu.
    pub fn label(self) -> &'static str {
        match self {
            Snap::Main => "Main",
            Snap::Line => "Line",
            Snap::Cell => "Cell",
            Snap::Off => "(none)",
            Snap::SixthStep => "1/6 step",
            Snap::QuarterStep => "1/4 step",
            Snap::ThirdStep => "1/3 step",
            Snap::HalfStep => "1/2 step",
            Snap::Step => "Step",
            Snap::SixthBeat => "1/6 beat",
            Snap::QuarterBeat => "1/4 beat",
            Snap::ThirdBeat => "1/3 beat",
            Snap::HalfBeat => "1/2 beat",
            Snap::Beat => "Beat",
            Snap::Bar => "Bar",
            Snap::Events => "Events",
        }
    }

    /// What the menu says beside it: the note value, triplets marked.
    pub fn hint(self) -> &'static str {
        match self {
            Snap::Main => "the session's Snapping switch",
            Snap::Line => "grid lines in view, by zoom",
            Snap::Cell => "start of the cell under the pointer",
            Snap::Off => "place freely",
            Snap::SixthStep => "1/96 · triplet",
            Snap::QuarterStep => "1/64",
            Snap::ThirdStep => "1/48 · triplet",
            Snap::HalfStep => "1/32",
            Snap::Step => "1/16",
            Snap::SixthBeat => "triplet",
            Snap::QuarterBeat => "",
            Snap::ThirdBeat => "triplet",
            Snap::HalfBeat => "",
            Snap::Beat => "",
            Snap::Bar => "",
            Snap::Events => "other notes' starts and ends",
        }
    }

    /// A step a third or a sixth of another: off the straight grid.
    pub fn is_triplet(self) -> bool {
        matches!(
            self,
            Snap::SixthStep | Snap::ThirdStep | Snap::SixthBeat | Snap::ThirdBeat
        )
    }

    /// The short label on the button.
    pub fn short(self, cx: &SnapCtx) -> String {
        let t = if self.is_triplet() { " T" } else { "" };
        match self {
            Snap::Main => format!("Main: {}", if cx.main_on { "Line" } else { "off" }),
            Snap::Off => "Off".into(),
            Snap::SixthStep => format!("1/96{t}"),
            Snap::QuarterStep => "1/64".into(),
            Snap::ThirdStep => format!("1/48{t}"),
            Snap::HalfStep => "1/32".into(),
            Snap::Step => "1/16".into(),
            _ => format!("{}{t}", self.label()),
        }
    }

    /// The value it stands for after Main is followed.
    fn resolved(self, cx: &SnapCtx) -> Snap {
        match self {
            Snap::Main if cx.main_on => Snap::Line,
            Snap::Main => Snap::Off,
            s => s,
        }
    }

    /// The grid step in quarter notes, 0 for none (Off and Events).
    pub fn step(self, cx: &SnapCtx) -> f64 {
        let step = 0.25;
        match self.resolved(cx) {
            Snap::Main | Snap::Off | Snap::Events => 0.0,
            Snap::Line | Snap::Cell => line_step(cx),
            Snap::SixthStep => step / 6.0,
            Snap::QuarterStep => step / 4.0,
            Snap::ThirdStep => step / 3.0,
            Snap::HalfStep => step / 2.0,
            Snap::Step => step,
            Snap::SixthBeat => cx.beat / 6.0,
            Snap::QuarterBeat => cx.beat / 4.0,
            Snap::ThirdBeat => cx.beat / 3.0,
            Snap::HalfBeat => cx.beat / 2.0,
            Snap::Beat => cx.beat,
            Snap::Bar => cx.bar,
        }
    }

    /// The step the grid is drawn at: the snap's own, or the lines in
    /// view when it has none.
    pub fn drawn_step(self, cx: &SnapCtx) -> f64 {
        match self.step(cx) {
            s if s > 0.0 => s,
            _ => line_step(cx),
        }
    }

    /// Where a note put at `b` (beats into the clip) lands: `down` for a
    /// new note (the step it is in), else the nearest. `edges` are the
    /// other notes' starts and ends (for Events). `free` (Alt held)
    /// places it as it is.
    pub fn place(self, b: f64, cx: &SnapCtx, edges: &[f64], down: bool, free: bool) -> f64 {
        if free || !b.is_finite() {
            return b;
        }
        let r = self.resolved(cx);
        if r == Snap::Events {
            let tol = (EVENT_PX / cx.zoom.max(1e-3)) as f64;
            return edges
                .iter()
                .copied()
                .filter(|e| (e - b).abs() <= tol)
                .min_by(|x, y| (x - b).abs().total_cmp(&(y - b).abs()))
                .unwrap_or(b);
        }
        let step = self.step(cx);
        if step <= 1e-9 {
            return b;
        }
        if down || r == Snap::Cell {
            (b / step + 1e-9).floor() * step
        } else {
            (b / step).round() * step
        }
    }
}

/// The grid lines in view: the finest of bar, beat, half beat, quarter
/// beat... at least [`LINE_PX`] apart (or whole bars, doubled, when even a
/// bar is narrower).
pub fn line_step(cx: &SnapCtx) -> f64 {
    let zoom = cx.zoom.max(1e-3) as f64;
    let wide = |s: f64| s * zoom >= LINE_PX as f64;
    let bar = if cx.bar > 0.0 { cx.bar } else { 4.0 };
    if !wide(bar) {
        let mut s = bar;
        while !wide(s) && s < 1e6 {
            s *= 2.0;
        }
        return s;
    }
    let mut best = bar;
    let beat = if cx.beat > 0.0 { cx.beat } else { 1.0 };
    let mut s = beat;
    while s >= 1.0 / 256.0 {
        if s < bar - 1e-9 && wide(s) {
            best = s;
        }
        s /= 2.0;
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cx(zoom: f32) -> SnapCtx {
        SnapCtx {
            zoom,
            ..SnapCtx::default()
        }
    }

    #[test]
    fn each_fixed_value_quantizes_to_its_step() {
        let c = cx(80.0);
        let cases = [
            (Snap::SixthStep, 0.25 / 6.0),
            (Snap::QuarterStep, 0.0625),
            (Snap::ThirdStep, 0.25 / 3.0),
            (Snap::HalfStep, 0.125),
            (Snap::Step, 0.25),
            (Snap::SixthBeat, 1.0 / 6.0),
            (Snap::QuarterBeat, 0.25),
            (Snap::ThirdBeat, 1.0 / 3.0),
            (Snap::HalfBeat, 0.5),
            (Snap::Beat, 1.0),
            (Snap::Bar, 4.0),
        ];
        for (s, step) in cases {
            assert!((s.step(&c) - step).abs() < 1e-12, "{s:?}");
            // 0.3 of a step past the 7th line: back to it; 0.7: on to the 8th.
            let near = s.place(step * 7.3, &c, &[], false, false);
            assert!((near - step * 7.0).abs() < 1e-9, "{s:?} {near}");
            let on = s.place(step * 7.7, &c, &[], false, false);
            assert!((on - step * 8.0).abs() < 1e-9, "{s:?} {on}");
            // Drawing takes the step it is in.
            let down = s.place(step * 7.7, &c, &[], true, false);
            assert!((down - step * 7.0).abs() < 1e-9, "{s:?} {down}");
            // Alt: as it is.
            assert_eq!(s.place(step * 7.3, &c, &[], false, true), step * 7.3);
        }
        // In 6/8 the beat is an eighth note.
        let six = SnapCtx {
            beat: 0.5,
            bar: 3.0,
            ..c
        };
        assert_eq!(Snap::Beat.step(&six), 0.5);
        assert_eq!(Snap::ThirdBeat.step(&six), 0.5 / 3.0);
        assert_eq!(Snap::Bar.step(&six), 3.0);
        assert_eq!(Snap::Off.place(1.234, &c, &[], false, false), 1.234);
        assert!(Snap::ThirdBeat.is_triplet() && Snap::SixthStep.is_triplet());
        assert!(!Snap::HalfBeat.is_triplet());
        assert_eq!(Snap::ThirdBeat.short(&c), "1/3 beat T");
        assert_eq!(Snap::Step.short(&c), "1/16");
        assert_eq!(Snap::Line.short(&c), "Line");
    }

    #[test]
    fn line_adapts_to_the_zoom_and_cell_takes_the_cell_start() {
        // 80 points a beat: a sixteenth is 20 points, a 32nd 10 (too close).
        assert_eq!(line_step(&cx(80.0)), 0.25);
        // Zoomed in: finer; out: beats, then bars, then pairs of bars.
        assert_eq!(line_step(&cx(400.0)), 1.0 / 32.0);
        assert_eq!(line_step(&cx(20.0)), 1.0);
        assert_eq!(line_step(&cx(2.0)), 8.0);
        assert_eq!(Snap::Line.step(&cx(400.0)), 1.0 / 32.0);
        assert_eq!(Snap::Line.place(0.9, &cx(20.0), &[], false, false), 1.0);
        assert_eq!(Snap::Cell.place(0.9, &cx(20.0), &[], false, false), 0.0);
        // Main follows the session's switch.
        let off = SnapCtx {
            main_on: false,
            ..cx(80.0)
        };
        assert_eq!(Snap::Main.step(&cx(80.0)), 0.25);
        assert_eq!(Snap::Main.step(&off), 0.0);
        assert_eq!(Snap::Main.place(0.3, &off, &[], false, false), 0.3);
        assert_eq!(Snap::Main.short(&off), "Main: off");
        // With no step of their own, the lines in view are drawn.
        assert_eq!(Snap::Off.drawn_step(&cx(80.0)), 0.25);
        assert_eq!(Snap::Bar.drawn_step(&cx(80.0)), 4.0);
    }

    #[test]
    fn events_pull_to_a_neighbouring_notes_edge() {
        let c = cx(100.0); // EVENT_PX is 0.14 of a beat
        let edges = [1.0, 1.75, 3.0];
        assert_eq!(Snap::Events.place(1.7, &c, &edges, false, false), 1.75);
        assert_eq!(Snap::Events.place(1.1, &c, &edges, true, false), 1.0);
        // Too far from any: where it is.
        assert_eq!(Snap::Events.place(2.4, &c, &edges, false, false), 2.4);
        assert_eq!(Snap::Events.place(1.7, &c, &edges, false, true), 1.7);
        assert_eq!(Snap::Events.step(&c), 0.0);
    }

    #[test]
    fn ctrl_g_cycles_and_the_choice_is_saved() {
        assert_eq!(Snap::Line.cycled(false), Snap::Step);
        assert_eq!(Snap::Off.cycled(false), Snap::Line);
        assert_eq!(Snap::Line.cycled(true), Snap::Off);
        assert_eq!(Snap::Cell.cycled(false), Snap::Line);
        let mut p = crate::settings::Prefs::default();
        assert_eq!(p.piano_snap, Snap::Step, "as the old 1/16 grid");
        p.piano_snap = Snap::ThirdBeat;
        let back: crate::settings::Prefs =
            serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back.piano_snap, Snap::ThirdBeat);
        let old: crate::settings::Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(old.piano_snap, Snap::Step);
    }
}
