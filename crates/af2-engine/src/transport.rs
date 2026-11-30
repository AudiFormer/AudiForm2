// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Where playback goes: the stop point and the loop or skipped range.
//!
//! Pure position logic, shared by the audio thread and its tests. Times
//! are in whatever unit the caller uses (seconds on the audio thread,
//! frames in the tests). Jumps are exact: what playback overshoots a seam
//! by carries over to the far side, so no sample is lost or repeated.

/// The repeat or skip part of a plan.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Region {
    /// Play straight through.
    #[default]
    None,
    /// Reaching `end` from before it jumps back to `start`. Starting at or
    /// after `end` plays straight on.
    Loop { start: f64, end: f64 },
    /// Reaching `start` jumps on to `end`; starting inside starts at `end`.
    Skip { start: f64, end: f64 },
}

impl Region {
    /// A loop or skip with no length (under a microsecond) is no region.
    fn real(self) -> Region {
        match self {
            Region::Loop { start, end } | Region::Skip { start, end } if end <= start + 1e-6 => {
                Region::None
            }
            r => r,
        }
    }
}

/// What happens at a seam.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Stop,
    Jump(f64),
}

/// Where playback stops and what it repeats or skips.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plan {
    /// Playback stops here (`f64::INFINITY`: never).
    pub stop: f64,
    pub region: Region,
}

impl Default for Plan {
    fn default() -> Plan {
        Plan {
            stop: f64::INFINITY,
            region: Region::None,
        }
    }
}

impl Plan {
    pub fn new(stop: f64, region: Region) -> Plan {
        Plan {
            stop,
            region: region.real(),
        }
    }

    /// Where playback asked to start at `t` really starts: inside a
    /// skipped range it starts at the range's end; past a loop it rolls
    /// over into the loop's start (before it, it plays into the loop).
    pub fn start_at(&self, t: f64) -> f64 {
        match self.region.real() {
            Region::Skip { start, end } if t >= start && t < end => end,
            Region::Loop { start, end } if t >= end => start,
            _ => t,
        }
    }

    /// The next seam at or after `t`, and what happens there.
    pub fn next_seam(&self, t: f64) -> (f64, Action) {
        match self.region.real() {
            Region::Loop { start, end } if t < end => (end, Action::Jump(start)),
            Region::Skip { start, end } if t < start && start < self.stop => {
                (start, Action::Jump(end))
            }
            _ => (self.stop, Action::Stop),
        }
    }

    /// The program's end moved from `old` to `new` while playing at `pos`:
    /// the plan that follows it, and where to jump (if anywhere), or None
    /// when nothing in the plan was tied to the old end.
    ///
    /// - A stop point at the old end moves to the new one. Plain playback
    ///   already past a shorter new end plays on to the old one rather
    ///   than stopping dead.
    /// - A loop of the whole program (`whole_loop`) ending at the old end
    ///   now wraps at the new end; a playhead left past a shorter one goes
    ///   round to the loop's start at once.
    pub fn follow_end(
        &self,
        old: f64,
        new: f64,
        pos: f64,
        whole_loop: bool,
    ) -> Option<(Option<f64>, Plan)> {
        if !old.is_finite() || !new.is_finite() || (old - new).abs() < 1e-9 {
            return None;
        }
        let at_old = |x: f64| (x - old).abs() < 1e-9;
        let mut region = self.region;
        let mut jump = None;
        if let Region::Loop { start, end } = region {
            if whole_loop && at_old(end) {
                region = Region::Loop { start, end: new };
                if pos >= new {
                    jump = Some(start);
                }
            }
        }
        let mut stop = if at_old(self.stop) { new } else { self.stop };
        match region {
            Region::Loop { end, .. } => stop = stop.max(end),
            _ if stop <= pos => stop = self.stop,
            _ => {}
        }
        let plan = Plan::new(stop, region);
        (plan != *self || jump.is_some()).then_some((jump, plan))
    }

    /// Plays `d` on from `t`: the position reached, or None when playback
    /// stopped (at the stop point) on the way.
    pub fn advance(&self, mut t: f64, mut d: f64) -> Option<f64> {
        loop {
            let (at, action) = self.next_seam(t);
            if t + d < at {
                return Some(t + d);
            }
            d -= at - t;
            match action {
                Action::Stop => return None,
                Action::Jump(to) => t = to,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn looping(a: f64, b: f64) -> Plan {
        Plan::new(f64::INFINITY, Region::Loop { start: a, end: b })
    }

    #[test]
    fn a_loop_wraps_to_its_start_not_where_play_began() {
        let p = looping(100.0, 200.0);
        assert_eq!(p.advance(50.0, 40.0), Some(90.0));
        assert_eq!(p.advance(50.0, 150.0), Some(100.0));
        assert_eq!(p.advance(50.0, 275.0), Some(125.0));
        // Started inside: back to the loop start, not to 150.
        assert_eq!(p.advance(150.0, 60.0), Some(110.0));
    }

    #[test]
    fn starting_after_a_loop_rolls_into_its_start() {
        let p = looping(100.0, 200.0);
        assert_eq!(p.start_at(300.0), 100.0);
        assert_eq!(p.start_at(200.0), 100.0);
        assert_eq!(p.start_at(50.0), 50.0);
        assert_eq!(p.start_at(150.0), 150.0);
    }

    #[test]
    fn a_skip_jumps_over_its_range() {
        let p = Plan::new(
            f64::INFINITY,
            Region::Skip {
                start: 100.0,
                end: 200.0,
            },
        );
        assert_eq!(p.advance(50.0, 60.0), Some(210.0));
        assert_eq!(p.start_at(150.0), 200.0);
        assert_eq!(p.start_at(50.0), 50.0);
    }

    #[test]
    fn the_stop_point_stops() {
        let p = Plan::new(200.0, Region::None);
        assert_eq!(p.advance(150.0, 49.0), Some(199.0));
        assert_eq!(p.advance(150.0, 50.0), None);
        // A skip past the stop point never happens.
        let p = Plan::new(
            80.0,
            Region::Skip {
                start: 100.0,
                end: 200.0,
            },
        );
        assert_eq!(p.advance(50.0, 40.0), None);
    }

    #[test]
    fn a_whole_program_loop_follows_a_moved_end() {
        // Looping 0..200 (the whole program); the last clip grows to 300.
        let p = Plan::new(
            200.0,
            Region::Loop {
                start: 0.0,
                end: 200.0,
            },
        );
        let (jump, q) = p.follow_end(200.0, 300.0, 150.0, true).unwrap();
        assert_eq!(jump, None);
        assert_eq!(
            q.region,
            Region::Loop {
                start: 0.0,
                end: 300.0
            }
        );
        assert_eq!(q.advance(150.0, 100.0), Some(250.0));
        assert_eq!(q.advance(150.0, 160.0), Some(10.0));
        // Shrunk to 120 with the playhead at 150: round to the start now.
        let (jump, q) = p.follow_end(200.0, 120.0, 150.0, true).unwrap();
        assert_eq!(jump, Some(0.0));
        assert_eq!(q.advance(0.0, 130.0), Some(10.0));
        // A selection loop that happens to end at the end stays put.
        assert_eq!(
            p.follow_end(200.0, 300.0, 150.0, false).map(|r| r.1.region),
            Some(p.region)
        );
        // Nothing moved: nothing to do.
        assert_eq!(p.follow_end(200.0, 200.0, 150.0, true), None);
    }

    #[test]
    fn a_stop_at_the_end_follows_a_moved_end() {
        let p = Plan::new(200.0, Region::None);
        let (_, q) = p.follow_end(200.0, 300.0, 150.0, false).unwrap();
        assert_eq!(q.stop, 300.0);
        // Already past a shorter end: plays on to the old one.
        assert_eq!(p.follow_end(200.0, 100.0, 150.0, false), None);
        // A stop at a selection's end is not the program's end.
        let s = Plan::new(80.0, Region::None);
        assert_eq!(s.follow_end(200.0, 300.0, 50.0, false), None);
    }

    #[test]
    fn an_empty_region_is_ignored() {
        let p = Plan::new(
            f64::INFINITY,
            Region::Loop {
                start: 5.0,
                end: 5.0,
            },
        );
        assert_eq!(p.region, Region::None);
        assert_eq!(p.advance(0.0, 10.0), Some(10.0));
    }
}
