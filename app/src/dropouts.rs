// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Dropped sound, shown on the status bar for a few seconds whenever it
//! happens: a short code per cause with how many times (`CPU ×3`), just
//! left of the file or session info. Hovering says what each means.
//!
//! The counts come from the audio threads ([`af2_engine::health`] and the
//! plug-in pipeline's late blocks); this only notices them growing.

use std::time::{Duration, Instant};

/// How long the note stays after the last dropout.
pub const SHOW: Duration = Duration::from_secs(5);

/// The causes, in the order they show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// The audio callback took longer than its buffer lasts.
    Cpu,
    /// A plug-in's block came late and was given dry or silent.
    Plugin,
    /// Recorded input lost: the take's buffer was full.
    Record,
    /// A long file's part wasn't loaded from disk in time.
    Disk,
}

pub const CAUSES: [Cause; 4] = [Cause::Cpu, Cause::Plugin, Cause::Record, Cause::Disk];

impl Cause {
    /// The short code on the bar.
    pub fn code(self) -> &'static str {
        match self {
            Cause::Cpu => "CPU",
            Cause::Plugin => "PLUG",
            Cause::Record => "REC",
            Cause::Disk => "DISK",
        }
    }

    /// What it means and what helps, for the tooltip (English; translated
    /// where shown).
    pub fn meaning(self) -> &'static str {
        match self {
            Cause::Cpu => "CPU: a buffer of sound wasn't ready in time (it took too long to make, or the computer started it late), so the device ran dry (a click or gap). A larger buffer size, or fewer heavy plug-ins, helps.",
            Cause::Plugin => "PLUG: an outside plug-in answered late, so a block played dry or silent. Pre-rendering that track, or a larger buffer, helps.",
            Cause::Record => "REC: recorded input was lost because the take could not be written fast enough. Close other programs using the disk.",
            Cause::Disk => "DISK: part of a long file was not read from disk in time, so it played as silence there.",
        }
    }

    /// The running total for this cause.
    fn total(self) -> u64 {
        use std::sync::atomic::Ordering::Relaxed;
        match self {
            Cause::Cpu => af2_engine::health::OVERRUNS.load(Relaxed),
            Cause::Plugin => af2_vst3::live::LATE_BLOCKS.load(Relaxed),
            Cause::Record => af2_engine::health::INPUT_LOST.load(Relaxed),
            Cause::Disk => af2_engine::health::DISK_LATE.load(Relaxed),
        }
    }
}

/// Notices dropouts and keeps the current burst for the status bar.
#[derive(Debug, Default)]
pub struct Watch {
    /// The totals last seen (None before the first look: what happened
    /// before the window opened is not shown).
    seen: Option<[u64; 4]>,
    /// The burst on show: dropouts per cause since it began, and when the
    /// last one came.
    burst: [u64; 4],
    last: Option<Instant>,
}

impl Watch {
    /// Call every frame.
    pub fn poll(&mut self, now: Instant) {
        let totals = CAUSES.map(Cause::total);
        self.observe(totals, now);
    }

    /// Takes the totals `totals` seen at `now`.
    pub fn observe(&mut self, totals: [u64; 4], now: Instant) {
        if self.last.is_some_and(|t| now.duration_since(t) >= SHOW) {
            self.burst = [0; 4];
            self.last = None;
        }
        let Some(seen) = self.seen.replace(totals) else {
            return;
        };
        let mut any = false;
        for k in 0..4 {
            let grew = totals[k].saturating_sub(seen[k]);
            if grew > 0 {
                // Recorded input counts frames: one dropout per burst of
                // them is what a person hears.
                self.burst[k] += if CAUSES[k] == Cause::Record { 1 } else { grew };
                any = true;
            }
        }
        if any {
            self.last = Some(now);
        }
    }

    /// What the bar shows now: (cause, count) for each cause in the burst,
    /// and how long until it goes. None when there is nothing to show.
    pub fn showing(&self, now: Instant) -> Option<(Vec<(Cause, u64)>, Duration)> {
        let last = self.last?;
        let age = now.duration_since(last);
        if age >= SHOW {
            return None;
        }
        let list: Vec<(Cause, u64)> = CAUSES
            .iter()
            .zip(self.burst)
            .filter(|(_, n)| *n > 0)
            .map(|(c, n)| (*c, n))
            .collect();
        (!list.is_empty()).then_some((list, SHOW - age))
    }
}

/// The bar's words for a burst: "⚠ CPU ×3 · PLUG ×1".
pub fn label(list: &[(Cause, u64)]) -> String {
    let parts: Vec<String> = list
        .iter()
        .map(|(c, n)| {
            if *n == 1 {
                c.code().to_string()
            } else {
                format!("{} ×{n}", c.code())
            }
        })
        .collect();
    format!("⚠ {}", parts.join(" · "))
}

/// What the status bar's words stand on: the theme's background, or under
/// a bar picture its raised panel.
pub fn bar_ground(th: &crate::theme::Theme) -> [u8; 3] {
    if th.bar_picture.is_empty() {
        th.background
    } else {
        th.panel_raised
    }
}

/// The colour of the status bar's warnings and errors: the theme's second
/// accent where it reads on the bar, else that one darkened or lightened
/// until it does.
pub fn bar_warning(th: &crate::theme::Theme) -> [u8; 3] {
    crate::theme::readable(&[bar_ground(th)], &[th.accent_alt], crate::theme::READ_TEXT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warnings_read_on_the_bar_in_every_theme() {
        for th in crate::theme::Theme::builtins() {
            let r = crate::mall_life::contrast(bar_warning(&th), bar_ground(&th));
            assert!(r >= 4.4, "{}: {r:.2}:1", th.name);
        }
    }

    #[test]
    fn nothing_from_before_the_first_look() {
        let mut w = Watch::default();
        let t = Instant::now();
        w.observe([5, 2, 900, 1], t);
        assert!(w.showing(t).is_none());
    }

    #[test]
    fn a_dropout_shows_for_a_while_then_goes() {
        let mut w = Watch::default();
        let t = Instant::now();
        w.observe([0; 4], t);
        w.observe([3, 0, 0, 0], t + Duration::from_millis(10));
        let (list, _) = w.showing(t + Duration::from_secs(1)).expect("shown");
        assert_eq!(list, vec![(Cause::Cpu, 3)]);
        assert_eq!(label(&list), "⚠ CPU ×3");
        assert!(w.showing(t + Duration::from_secs(6)).is_none());
    }

    #[test]
    fn a_burst_adds_up_and_recorded_frames_count_once() {
        let mut w = Watch::default();
        let t = Instant::now();
        w.observe([0; 4], t);
        w.observe([1, 0, 480, 0], t + Duration::from_secs(1));
        w.observe([2, 1, 960, 0], t + Duration::from_secs(4));
        // Still inside the burst 4.5 s after it began: the last came at 4 s.
        let (list, _) = w.showing(t + Duration::from_millis(8500)).expect("shown");
        assert_eq!(list, vec![(Cause::Cpu, 2), (Cause::Plugin, 1), (Cause::Record, 2)]);
        assert_eq!(label(&list), "⚠ CPU ×2 · PLUG · REC ×2");
    }

    #[test]
    fn a_new_burst_starts_from_nothing() {
        let mut w = Watch::default();
        let t = Instant::now();
        w.observe([0; 4], t);
        w.observe([4, 0, 0, 0], t);
        w.observe([4, 0, 0, 1], t + Duration::from_secs(10));
        let (list, _) = w.showing(t + Duration::from_secs(10)).expect("shown");
        assert_eq!(list, vec![(Cause::Disk, 1)]);
    }
}
