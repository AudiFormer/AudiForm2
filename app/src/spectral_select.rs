// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Spectral selection and editing in the Waveform editor's spectral
//! display: the Box, Lasso and Brush selection tools, Spot Repair, the
//! actions on a selection (Reduce 12 dB / 24 dB, Remove, Repair), the
//! floating bar over a selection, the divider between waveform and
//! spectrum, and the spectrogram's own colours.
//!
//! A selection is a set of shapes in time x frequency. Frequencies are
//! kept on a fixed internal logarithmic axis ([`hz_to_u`]), not on the
//! screen, so a selection stays on the same sounds while the display
//! zooms or changes scale. Each channel has its own band in the display;
//! a selection drawn in one band shows in every band, and an edit reaches
//! every channel switched on (see [`crate::wave_channels`]), one channel
//! at a time, in a background job. Playing with a spectral selection
//! plays only its sounds, over its time span (looping with Loop
//! Playback): see [`audition`].

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;

use af2_core::AudioBuffer;
use af2_dsp::spectral_edit::{edit_channel, Action, Grid};
use egui::{pos2, vec2, Align2, Color32, Pos2, Rect, Sense, Stroke};

use crate::i18n::tr;
use crate::state::{DocId, State, Tool, View};
use crate::theme::ca;
use crate::zoom::SpecView;

// ------------------------------------------------------------- model

/// The internal frequency axis: octaves above 50 Hz, roughly (log2 of
/// 1 + f / 50), so it is logarithmic over the audible range and still
/// holds 0 Hz.
pub fn hz_to_u(f: f64) -> f64 {
    (1.0 + f.max(0.0) / 50.0).log2()
}

pub fn u_to_hz(u: f64) -> f64 {
    (u.exp2() - 1.0) * 50.0
}

/// A point of a selection: seconds, and frequency on the internal axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SPoint {
    pub t: f64,
    pub u: f64,
}

/// One shape of a spectral selection.
#[derive(Debug, Clone, PartialEq)]
pub enum Region {
    /// Two opposite corners.
    Box { a: SPoint, b: SPoint },
    /// A closed outline (even-odd fill).
    Lasso(Vec<SPoint>),
    /// A stroke of round dabs, radius `rt` seconds by `ru` axis units.
    /// `erase`: painted with Alt, it takes its area out of the shapes
    /// drawn before it.
    Brush {
        pts: Vec<SPoint>,
        rt: f64,
        ru: f64,
        erase: bool,
    },
}

impl Region {
    /// (t0, t1, u0, u1) around the shape.
    pub fn bounds(&self) -> Option<(f64, f64, f64, f64)> {
        let (pts, rt, ru): (Vec<SPoint>, f64, f64) = match self {
            Region::Box { a, b } => (vec![*a, *b], 0.0, 0.0),
            Region::Lasso(p) => (p.clone(), 0.0, 0.0),
            Region::Brush { pts, rt, ru, .. } => (pts.clone(), *rt, *ru),
        };
        if pts.is_empty() {
            return None;
        }
        let mut b = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for p in pts {
            b = (b.0.min(p.t), b.1.max(p.t), b.2.min(p.u), b.3.max(p.u));
        }
        Some((b.0 - rt, b.1 + rt, b.2 - ru, b.3 + ru))
    }

    /// An Alt brush stroke, which takes away instead of adding.
    pub fn erases(&self) -> bool {
        matches!(self, Region::Brush { erase: true, .. })
    }

    /// Whether the shape covers anything at all.
    fn usable(&self) -> bool {
        match self {
            Region::Box { a, b } => (a.t - b.t).abs() > 1e-9 && (a.u - b.u).abs() > 1e-9,
            Region::Lasso(p) => p.len() >= 3,
            Region::Brush { pts, rt, ru, .. } => !pts.is_empty() && *rt > 0.0 && *ru > 0.0,
        }
    }
}

static NEXT_VERSION: AtomicU64 = AtomicU64::new(1);

/// A document's spectral selection.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpecSel {
    pub regions: Vec<Region>,
    /// Changes whenever the selection does (unique across documents).
    pub version: u64,
    /// Per shape: the drawn shape it belongs to and which harmonic of it
    /// it is (1 is the shape as drawn). Shorter than `regions` means the
    /// rest are shapes of their own.
    pub harm: Vec<Tag>,
}

/// Which drawn shape a selection shape comes from, and which harmonic of
/// it it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tag {
    pub group: u32,
    pub k: u8,
}

static NEXT_GROUP: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

fn new_group() -> u32 {
    NEXT_GROUP.fetch_add(1, Ordering::Relaxed)
}

/// The Harmonics setting: bit k set takes the kth harmonic (bit 1 is the
/// shape as drawn). Only bit 1: off.
pub type HarmSet = u64;
/// Just what is drawn.
pub const HARM_OFF: HarmSet = 1 << 1;
/// Every harmonic, up to the top of the spectrum.
pub const HARM_ALL: HarmSet = !1;

impl SpecSel {
    pub fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }

    /// The selection's lowest and highest frequency, in Hz.
    pub fn freq_edges(&self) -> Option<(f64, f64)> {
        let (_, _, u0, u1) = self.bounds()?;
        Some((u_to_hz(u0).max(0.0), u_to_hz(u1).max(0.0)))
    }

    /// Moves the selection's low and high edges to `lo` and `hi` Hz, its
    /// shapes stretched along frequency to fit between them (a box's
    /// edges are simply set).
    pub fn set_freq_edges(&mut self, lo: f64, hi: f64) {
        let Some((_, _, u0, u1)) = self.bounds() else { return };
        let (n0, n1) = (hz_to_u(lo.min(hi)), hz_to_u(lo.max(hi)));
        if n1 - n0 < 1e-6 || u1 - u0 < 1e-9 {
            return;
        }
        let s = (n1 - n0) / (u1 - u0);
        let map = |u: f64| n0 + (u - u0) * s;
        for r in &mut self.regions {
            match r {
                Region::Box { a, b } => {
                    a.u = map(a.u);
                    b.u = map(b.u);
                }
                Region::Lasso(pts) => pts.iter_mut().for_each(|p| p.u = map(p.u)),
                Region::Brush { pts, ru, .. } => {
                    pts.iter_mut().for_each(|p| p.u = map(p.u));
                    *ru *= s;
                }
            }
        }
        self.bump();
    }

    fn bump(&mut self) {
        self.version = NEXT_VERSION.fetch_add(1, Ordering::Relaxed);
    }

    /// `harm` as long as `regions` (missing ones: shapes of their own).
    fn fill_tags(&mut self) {
        while self.harm.len() < self.regions.len() {
            self.harm.push(Tag {
                group: new_group(),
                k: 1,
            });
        }
        self.harm.truncate(self.regions.len());
    }

    pub fn clear(&mut self) {
        self.harm.clear();
        if !self.regions.is_empty() {
            self.regions.clear();
            self.bump();
        }
    }

    pub fn push(&mut self, r: Region) {
        self.fill_tags();
        self.harm.push(Tag {
            group: new_group(),
            k: 1,
        });
        self.regions.push(r);
        self.bump();
    }

    /// Drops every shape from `n` on.
    fn truncate(&mut self, n: usize) {
        self.regions.truncate(n);
        self.harm.truncate(n);
        self.bump();
    }

    /// Harmonics changed while there is a selection: every drawn shape
    /// gets the harmonics in `set` again (found from whichever of its
    /// shapes is left).
    pub fn set_harmonics(&mut self, set: HarmSet, ny: f64) {
        if self.regions.is_empty() {
            return;
        }
        let set = if set & HARM_ALL == 0 { HARM_OFF } else { set };
        self.fill_tags();
        let mut seen: Vec<u32> = Vec::new();
        let mut drawn: Vec<(u32, Region)> = Vec::new();
        for (r, t) in self.regions.iter().zip(&self.harm) {
            if !seen.contains(&t.group) {
                seen.push(t.group);
                drawn.push((t.group, harmonic_shift(r, t.k.max(1) as f64, 1.0)));
            }
        }
        self.regions.clear();
        self.harm.clear();
        for (group, r) in drawn {
            if set & HARM_OFF != 0 {
                self.regions.push(r.clone());
                self.harm.push(Tag { group, k: 1 });
            }
            for (k, h) in harmonics_of(&r, set, ny) {
                self.regions.push(h);
                self.harm.push(Tag { group, k });
            }
        }
        self.bump();
    }

    /// (t0, t1, u0, u1) around every shape.
    pub fn bounds(&self) -> Option<(f64, f64, f64, f64)> {
        self.regions
            .iter()
            .filter(|r| !r.erases())
            .filter_map(Region::bounds)
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1), a.2.min(b.2), a.3.max(b.3)))
    }

    /// Whether any shape adds to the selection (erase strokes alone
    /// select nothing).
    pub fn adds_anything(&self) -> bool {
        self.regions.iter().any(|r| !r.erases() && r.usable())
    }
}

// --------------------------------------------------------- rasterising

/// Where the horizontal line at `u` crosses `r`: intervals in seconds.
fn row_intervals(r: &Region, u: f64, out: &mut Vec<(f64, f64)>) {
    match r {
        Region::Box { a, b } => {
            if u >= a.u.min(b.u) && u <= a.u.max(b.u) {
                out.push((a.t.min(b.t), a.t.max(b.t)));
            }
        }
        Region::Lasso(pts) => {
            let n = pts.len();
            if n < 3 {
                return;
            }
            let mut xs: Vec<f64> = Vec::new();
            for i in 0..n {
                let (p, q) = (pts[i], pts[(i + 1) % n]);
                if (p.u > u) != (q.u > u) {
                    xs.push(p.t + (u - p.u) * (q.t - p.t) / (q.u - p.u));
                }
            }
            xs.sort_by(f64::total_cmp);
            let (pairs, _) = xs.as_chunks::<2>();
            for w in pairs {
                out.push((w[0], w[1]));
            }
        }
        Region::Brush { pts, rt, ru, .. } => {
            if *rt <= 0.0 || *ru <= 0.0 {
                return;
            }
            // In units of the radius every dab is a unit disc and every
            // step between dabs a capsule.
            let y = u / ru;
            let pt = |p: &SPoint| (p.t / rt, p.u / ru);
            let disc = |(cx, cy): (f64, f64)| -> Option<(f64, f64)> {
                let dy = y - cy;
                (dy.abs() <= 1.0).then(|| {
                    let h = (1.0 - dy * dy).sqrt();
                    (cx - h, cx + h)
                })
            };
            for (i, p) in pts.iter().enumerate() {
                let a = pt(p);
                let mut span = disc(a);
                if i > 0 {
                    let b = pt(&pts[i - 1]);
                    let merge = |s: Option<(f64, f64)>, o: Option<(f64, f64)>| match (s, o) {
                        (Some(s), Some(o)) => Some((s.0.min(o.0), s.1.max(o.1))),
                        (s, None) => s,
                        (None, o) => o,
                    };
                    span = merge(span, disc(b));
                    span = merge(span, strip(a, b, y));
                }
                if let Some((x0, x1)) = span {
                    out.push((x0 * rt, x1 * rt));
                }
            }
        }
    }
}

/// The X range on the line Y = `y` within distance 1 of segment `a`-`b`
/// whose foot falls inside the segment.
fn strip(a: (f64, f64), b: (f64, f64), y: f64) -> Option<(f64, f64)> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dx.hypot(dy);
    if len < 1e-12 {
        return None;
    }
    let (ex, ey) = (dx / len, dy / len);
    let (nx, ny) = (-ey, ex);
    // lo <= k * X + c <= hi, solved for X.
    let solve = |k: f64, c: f64, lo: f64, hi: f64| -> Option<(f64, f64)> {
        if k.abs() < 1e-12 {
            (c >= lo && c <= hi).then_some((f64::NEG_INFINITY, f64::INFINITY))
        } else {
            let (p, q) = ((lo - c) / k, (hi - c) / k);
            Some((p.min(q), p.max(q)))
        }
    };
    let across = solve(nx, -nx * a.0 + ny * (y - a.1), -1.0, 1.0)?;
    let along = solve(ex, -ex * a.0 + ey * (y - a.1), 0.0, len)?;
    let (lo, hi) = (across.0.max(along.0), across.1.min(along.1));
    (lo <= hi && lo.is_finite() && hi.is_finite()).then_some((lo, hi))
}

/// Rasterises `regions` onto a grid of `us.len()` rows (frequency on the
/// internal axis) by `times.len()` columns (seconds, ascending): 1 inside,
/// 0 outside, row by row. A shape narrower than a column still marks the
/// nearest column.
pub fn rasterise(regions: &[Region], times: &[f64], us: &[f64]) -> Vec<f32> {
    let cols = times.len();
    let mut out = vec![0.0f32; cols * us.len()];
    if cols == 0 {
        return out;
    }
    let half = if cols > 1 {
        (times[1] - times[0]).abs() / 2.0
    } else {
        f64::INFINITY
    };
    let mut iv = Vec::new();
    for (row, &u) in us.iter().enumerate() {
        // In drawing order, so an erase stroke takes away only what was
        // drawn before it.
        for r in regions {
            iv.clear();
            row_intervals(r, u, &mut iv);
            let set = if r.erases() { 0.0 } else { 1.0 };
            let line = &mut out[row * cols..(row + 1) * cols];
            for &(t0, t1) in &iv {
                let i0 = times.partition_point(|&x| x < t0);
                let i1 = times.partition_point(|&x| x <= t1);
                if i0 < i1 {
                    line[i0..i1].iter_mut().for_each(|v| *v = set);
                } else if t1 >= times[0] - half && t0 <= times[cols - 1] + half {
                    let mid = (t0 + t1) / 2.0;
                    let i = times.partition_point(|&x| x < mid).min(cols - 1);
                    let j = if i > 0 && (times[i - 1] - mid).abs() < (times[i] - mid).abs() {
                        i - 1
                    } else {
                        i
                    };
                    line[j] = set;
                }
            }
        }
    }
    out
}

/// The weight grid for an edit of a file `len` samples long at `rate`,
/// with `fft`-sample frames at 75 % overlap. Frames are taken as inside
/// when their centre is, widened by one hop in time so the frames whose
/// windows reach well into the area take part, then feathered outward
/// (one frame in time, two bins in frequency) for soft edges. The view
/// plays no part, so the grid is the same at any zoom or scale.
pub fn edit_grid(regions: &[Region], rate: f64, len: usize, fft: usize) -> Option<Grid> {
    let usable: Vec<Region> = regions.iter().filter(|r| r.usable()).cloned().collect();
    if usable.is_empty() || len == 0 {
        return None;
    }
    let (t0, t1, _, _) = usable
        .iter()
        .filter_map(Region::bounds)
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1), a.2.min(b.2), a.3.max(b.3)))?;
    let probe = Grid::new(fft, 0, 0);
    let (n, hop) = (probe.fft, probe.hop);
    let last = ((len - 1) / hop) as i64;
    let k_lo = (((t0 * rate) / hop as f64).floor() as i64 - 3).clamp(0, last);
    let k_hi = (((t1 * rate) / hop as f64).ceil() as i64 + 3).clamp(0, last);
    if k_hi < k_lo {
        return None;
    }
    let frames = (k_hi - k_lo + 1) as usize;
    let bins = n / 2 + 1;
    let times: Vec<f64> = (0..frames)
        .map(|i| ((k_lo + i as i64) * hop as i64) as f64 / rate)
        .collect();
    let us: Vec<f64> = (0..bins)
        .map(|b| hz_to_u(b as f64 * rate / n as f64))
        .collect();
    // rows = bins, columns = frames.
    let hard = rasterise(&usable, &times, &us);
    let at = |f: i64, b: i64| -> f32 {
        if f < 0 || b < 0 || f >= frames as i64 || b >= bins as i64 {
            0.0
        } else {
            hard[b as usize * frames + f as usize]
        }
    };
    // Widen by one frame each way.
    let wide: Vec<f32> = (0..bins as i64)
        .flat_map(|b| (0..frames as i64).map(move |f| (b, f)))
        .map(|(b, f)| at(f - 1, b).max(at(f, b)).max(at(f + 1, b)))
        .collect();
    let wat = |f: i64, b: i64| -> f32 {
        if f < 0 || b < 0 || f >= frames as i64 || b >= bins as i64 {
            0.0
        } else {
            wide[b as usize * frames + f as usize]
        }
    };
    const FT: [f32; 3] = [0.5, 1.0, 0.5];
    const FF: [f32; 5] = [1.0 / 3.0, 2.0 / 3.0, 1.0, 2.0 / 3.0, 1.0 / 3.0];
    let mut g = Grid::new(n, k_lo, frames);
    for f in 0..frames as i64 {
        for b in 0..bins as i64 {
            let mut w = 0.0f32;
            for (i, ft) in FT.iter().enumerate() {
                for (j, ff) in FF.iter().enumerate() {
                    let v = wat(f + i as i64 - 1, b + j as i64 - 2) * ft * ff;
                    w = w.max(v);
                }
            }
            g.w[f as usize * bins + b as usize] = w;
        }
    }
    Some(g)
}

// -------------------------------------------------------- screen math

/// The spectral display's bands (one per channel, top to bottom) and the
/// mapping between the screen and selection points.
#[derive(Debug, Clone, Copy)]
pub struct Mapper {
    pub area: Rect,
    pub bands: usize,
    pub view: View,
    pub spec: SpecView,
    pub ny: f64,
    pub dur: f64,
}

impl Mapper {
    pub fn band_h(&self) -> f32 {
        self.area.height() / self.bands.max(1) as f32
    }

    pub fn band_rect(&self, k: usize) -> Rect {
        let h = self.band_h();
        Rect::from_min_size(
            pos2(self.area.left(), self.area.top() + h * k as f32),
            vec2(self.area.width(), h),
        )
    }

    pub fn band_of(&self, y: f32) -> usize {
        (((y - self.area.top()) / self.band_h()).floor().max(0.0) as usize)
            .min(self.bands.max(1) - 1)
    }

    /// The selection point under `pos`, kept inside band `k`: past the
    /// band's top or bottom it sits on that edge.
    pub fn point(&self, k: usize, pos: Pos2) -> SPoint {
        let r = self.band_rect(k);
        let y = pos.y.clamp(r.top(), r.bottom());
        let frac = ((r.bottom() - y) / r.height().max(1.0)) as f64;
        let x = pos.x.clamp(self.area.left(), self.area.right());
        let t = self.view.start
            + ((x - self.area.left()) / self.area.width().max(1.0)) as f64 * self.view.len;
        SPoint {
            t: t.clamp(0.0, self.dur),
            u: hz_to_u(self.spec.freq_at(frac, self.ny)),
        }
    }

    pub fn x(&self, t: f64) -> f32 {
        self.area.left() + ((t - self.view.start) / self.view.len) as f32 * self.area.width()
    }

    pub fn y(&self, k: usize, u: f64) -> f32 {
        let r = self.band_rect(k);
        r.bottom() - self.spec.pos(u_to_hz(u), self.ny) as f32 * r.height()
    }

    /// The brush's radius in selection units for a `px`-pixel radius at `pos`.
    fn brush_radius(&self, k: usize, pos: Pos2, px: f32) -> (f64, f64) {
        let rt = px as f64 / self.area.width().max(1.0) as f64 * self.view.len;
        let a = self.point(k, pos - vec2(0.0, px));
        let b = self.point(k, pos + vec2(0.0, px));
        (rt.max(1e-6), ((a.u - b.u).abs() / 2.0).max(1e-4))
    }
}

/// The frequency under `pos` in the spectrum `sa`, if it is over the
/// picture (not its frequency scale).
pub fn hz_at(st: &State, sa: Rect, pos: Pos2) -> Option<f64> {
    if !sa.contains(pos) || pos.x >= sa.right() - SCALE_W {
        return None;
    }
    let m = mapper(st, sa)?;
    Some(u_to_hz(m.point(m.band_of(pos.y), pos).u))
}

/// Whether the selection tools, not the frequency scale, take the
/// pointer at `pos`: always when the scale is not zoomed in (then it does
/// nothing), else over the selection or one of its edges.
pub fn takes_pointer(st: &State, sa: Rect, pos: Pos2) -> bool {
    if st.spec_tool().is_none() {
        return false;
    }
    if !st.spec.zoomed() {
        return true;
    }
    let (Some(m), Some(d)) = (mapper(st, sa), st.doc()) else {
        return false;
    };
    edge_hit(&m, &d.spec_sel, pos).is_some() || d.spec_sel.covers(m.point(m.band_of(pos.y), pos))
}

fn mapper(st: &State, area: Rect) -> Option<Mapper> {
    let d = st.doc()?;
    Some(Mapper {
        area,
        bands: d.buf.num_channels().clamp(1, crate::waveform::SPEC_MAX_CH),
        view: d.view,
        spec: st.spec,
        ny: d.buf.rate as f64 / 2.0,
        dur: d.duration(),
    })
}

// ------------------------------------------------------ interaction

#[derive(Debug, Clone, Copy)]
struct Drag {
    band: usize,
    tool: Tool,
    /// Last point added to a lasso or stroke, on screen.
    last: Pos2,
    /// The shape being drawn (its harmonics follow it).
    base: usize,
    harmonics: HarmSet,
}

fn drag_id() -> egui::Id {
    egui::Id::new("af2-spec-drag")
}

/// The middle of `r` in Hz (halfway between its lowest and highest).
fn centre_hz(r: &Region) -> Option<f64> {
    let (_, _, u0, u1) = r.bounds()?;
    Some((u_to_hz(u0) + u_to_hz(u1)) / 2.0)
}

/// `r`, which sits at harmonic `from` of some sound, moved to harmonic
/// `to`: the same shape and the same size in Hz, its middle at `to /
/// from` times where it was. (A copy, not a stretched shape.)
fn harmonic_shift(r: &Region, from: f64, to: f64) -> Region {
    let Some(c) = centre_hz(r) else {
        return r.clone();
    };
    shifted(r, 0.0, c / from * (to - from))
}

/// `r` moved `dt` seconds and `dhz` Hz: every point keeps its distance
/// in Hz from the others, so the shape keeps its size in Hz (on a
/// logarithmic display it looks smaller higher up).
pub fn shifted(r: &Region, dt: f64, dhz: f64) -> Region {
    let mv = |p: &SPoint| SPoint {
        t: p.t + dt,
        u: hz_to_u((u_to_hz(p.u) + dhz).max(0.0)),
    };
    match r {
        Region::Box { a, b } => Region::Box { a: mv(a), b: mv(b) },
        Region::Lasso(v) => Region::Lasso(v.iter().map(mv).collect()),
        Region::Brush { pts, rt, ru, erase } => Region::Brush {
            erase: *erase,
            pts: pts.iter().map(mv).collect(),
            rt: *rt,
            // The same height in Hz around each dab's new place.
            ru: {
                let mid = pts.iter().map(|p| p.u).sum::<f64>() / pts.len().max(1) as f64;
                let half = (u_to_hz(mid + ru) - u_to_hz(mid - ru)) / 2.0;
                let m = u_to_hz(mid) + dhz;
                ((hz_to_u(m + half) - hz_to_u((m - half).max(0.0))) / 2.0).max(1e-4)
            },
        },
    }
}

/// A copy of `r` at `k` times its frequency (see [`harmonic_shift`]).
pub fn harmonic(r: &Region, k: f64) -> Region {
    harmonic_shift(r, 1.0, k)
}

/// The harmonics in `set` above the first, each with its number, that
/// still fit below `ny` Hz.
pub fn harmonics_of(r: &Region, set: HarmSet, ny: f64) -> Vec<(u8, Region)> {
    let Some(c) = centre_hz(r) else {
        return Vec::new();
    };
    // A shape down at 0 Hz has no meaningful multiples.
    if c < 10.0 {
        return Vec::new();
    }
    (2..=63u8)
        .filter(|k| set & (1 << k) != 0)
        .map(|k| (k, harmonic(r, k as f64)))
        .take_while(|(_, h)| h.bounds().is_some_and(|b| u_to_hz(b.3) <= ny))
        .collect()
}

impl SpecSel {
    /// Shape `base` (being drawn) followed by its harmonics in `set`, and
    /// nothing after them. The drawn shape stays while drawing, so it can
    /// be seen; [`SpecSel::finish`] drops it if `set` leaves it out.
    fn regrow(&mut self, base: usize, set: HarmSet, ny: f64) {
        if set & HARM_ALL & !HARM_OFF == 0 || base >= self.regions.len() {
            return;
        }
        self.fill_tags();
        let group = self.harm[base].group;
        self.regions.truncate(base + 1);
        self.harm.truncate(base + 1);
        self.harm[base].k = 1;
        let more = harmonics_of(&self.regions[base], set, ny);
        for (k, h) in more {
            self.regions.push(h);
            self.harm.push(Tag { group, k });
        }
        self.bump();
    }

    /// Done drawing shape `base`: without the first harmonic in `set`, only
    /// its copies stay.
    fn finish(&mut self, base: usize, set: HarmSet) {
        if set & HARM_OFF == 0 && base < self.regions.len() && self.regions.len() > base + 1 {
            self.fill_tags();
            self.regions.remove(base);
            self.harm.remove(base);
            self.bump();
        }
    }
}

/// Which edges of the selection's outline a pointer is on.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Edges {
    l: bool,
    r: bool,
    t: bool,
    b: bool,
}

impl Edges {
    fn any(self) -> bool {
        self.l || self.r || self.t || self.b
    }

    fn cursor(self) -> egui::CursorIcon {
        use egui::CursorIcon as C;
        match ((self.l || self.r), (self.t || self.b)) {
            (true, true) if (self.l && self.t) || (self.r && self.b) => C::ResizeNwSe,
            (true, true) => C::ResizeNeSw,
            (true, false) => C::ResizeHorizontal,
            _ => C::ResizeVertical,
        }
    }
}

/// Stretching the whole selection by an edge or corner of its outline.
#[derive(Debug, Clone)]
struct Resize {
    edges: Edges,
    band: usize,
    orig: Vec<Region>,
    /// The outline when the drag began: seconds, and heights on the
    /// display (0 bottom, 1 top).
    t0: f64,
    t1: f64,
    f0: f64,
    f1: f64,
}

fn resize_id() -> egui::Id {
    egui::Id::new("af2-spec-resize")
}

/// How near an edge the pointer must be to take it, pixels.
const GRAB: f32 = 5.0;

/// The edges of the selection's outline under `pp`, and its band.
fn edge_hit(m: &Mapper, sel: &SpecSel, pp: Pos2) -> Option<(Edges, usize)> {
    let (t0, t1, u0, u1) = sel.bounds()?;
    let k = m.band_of(pp.y);
    let (x0, x1) = (m.x(t0), m.x(t1));
    let (yt, yb) = (m.y(k, u1), m.y(k, u0));
    let inx = pp.x > x0 - GRAB && pp.x < x1 + GRAB;
    let iny = pp.y > yt - GRAB && pp.y < yb + GRAB;
    let (dl, dr, dt, db) = (
        (pp.x - x0).abs(),
        (pp.x - x1).abs(),
        (pp.y - yt).abs(),
        (pp.y - yb).abs(),
    );
    let e = Edges {
        l: iny && dl < GRAB && dl <= dr,
        r: iny && dr < GRAB && dr < dl,
        t: inx && dt < GRAB && dt <= db,
        b: inx && db < GRAB && db < dt,
    };
    e.any().then_some((e, k))
}

impl Mapper {
    /// Height on the display (0 bottom, 1 top) of axis value `u`.
    fn frac(&self, u: f64) -> f64 {
        self.spec.pos(u_to_hz(u), self.ny)
    }

    fn unfrac(&self, f: f64) -> f64 {
        hz_to_u(self.spec.freq_at(f.clamp(0.0, 1.0), self.ny))
    }
}

/// Moving the whole selection by dragging inside it.
#[derive(Debug, Clone)]
struct Move {
    band: usize,
    orig: Vec<Region>,
    /// Where the drag began: seconds and Hz.
    t: f64,
    hz: f64,
}

fn move_id() -> egui::Id {
    egui::Id::new("af2-spec-move")
}

impl SpecSel {
    /// Whether point `p` is in the selection (in a shape, not erased).
    fn covers(&self, p: SPoint) -> bool {
        let mut iv = Vec::new();
        let mut inside = false;
        for r in &self.regions {
            iv.clear();
            row_intervals(r, p.u, &mut iv);
            if iv.iter().any(|&(a, b)| p.t >= a && p.t <= b) {
                inside = !r.erases();
            }
        }
        inside
    }
}

/// The selection moved so the point grabbed at (`mv.t`, `mv.hz`) is at
/// `to`, kept inside the file and below `ny` Hz.
fn moved(mv: &Move, to: SPoint, dur: f64, ny: f64) -> Vec<Region> {
    let sel = SpecSel {
        regions: mv.orig.clone(),
        ..Default::default()
    };
    let Some((t0, t1, u0, u1)) = sel.bounds() else {
        return mv.orig.clone();
    };
    let (lo, hi) = (u_to_hz(u0).max(0.0), u_to_hz(u1));
    let dt = (to.t - mv.t).clamp(-t0, (dur - t1).max(-t0));
    let dhz = (u_to_hz(to.u) - mv.hz).clamp(-lo, (ny - hi).max(-lo));
    mv.orig.iter().map(|r| shifted(r, dt, dhz)).collect()
}

/// The selection stretched so its outline's dragged edges follow `pp`.
fn stretched(m: &Mapper, rz: &Resize, pp: Pos2) -> Vec<Region> {
    let r = m.band_rect(rz.band);
    let ft = (((r.bottom() - pp.y) / r.height().max(1.0)) as f64).clamp(0.0, 1.0);
    let tt = m.point(rz.band, pp).t;
    let min_t = (m.view.len * 0.002).max(1e-4);
    let (mut t0, mut t1, mut f0, mut f1) = (rz.t0, rz.t1, rz.f0, rz.f1);
    if rz.edges.l {
        t0 = tt.min(t1 - min_t);
    }
    if rz.edges.r {
        t1 = tt.max(t0 + min_t);
    }
    if rz.edges.b {
        f0 = ft.min(f1 - 0.004);
    }
    if rz.edges.t {
        f1 = ft.max(f0 + 0.004);
    }
    let st = (t1 - t0) / (rz.t1 - rz.t0).max(1e-9);
    let sf = (f1 - f0) / (rz.f1 - rz.f0).max(1e-9);
    let map = |p: &SPoint| SPoint {
        t: t0 + (p.t - rz.t0) * st,
        u: m.unfrac(f0 + (m.frac(p.u) - rz.f0) * sf),
    };
    rz.orig
        .iter()
        .map(|reg| match reg {
            Region::Box { a, b } => Region::Box {
                a: map(a),
                b: map(b),
            },
            Region::Lasso(v) => Region::Lasso(v.iter().map(map).collect()),
            Region::Brush { pts, rt, ru, erase } => Region::Brush {
                erase: *erase,
                pts: pts.iter().map(map).collect(),
                rt: (rt * st).max(1e-6),
                ru: (ru * sf).max(1e-4),
            },
        })
        .collect()
}

/// The width of the spectrum's frequency scale (as the Waveform editor
/// draws it).
const SCALE_W: f32 = 46.0;

/// The spectral tools' pointer handling over the spectrum `sa`. Only
/// while a spectral tool is chosen; the response it returns covers the
/// spectrum, so the editor's time selection does not see those drags.
pub fn overlay(ui: &mut egui::Ui, st: &mut State, sa: Rect) -> Option<egui::Response> {
    let Some(tool) = st.spec_tool() else {
        return None;
    };
    if st.doc().is_none() {
        return None;
    }
    let resp = ui.interact(sa, egui::Id::new("af2-spec-sel"), Sense::click_and_drag());
    let m = mapper(st, sa)?;
    let shift = ui.input(|i| i.modifiers.shift);
    // Alt with the brush paints the selection away.
    let erase = tool == Tool::BrushSelect && ui.input(|i| i.modifiers.alt);
    let brush_r = st.brush_px / 2.0;
    let can_stretch = tool != Tool::SpotRepair && !shift && !erase;
    // Shapes reach the right edge, behind the frequency scale's numbers:
    // the scale gives the pointer up over a selection (see
    // [`takes_pointer`]), so an edge there can be grabbed again.
    let inside = |p: Pos2| pos2(p.x.min(sa.right()), p.y);
    let edge_at = |pp: Pos2| {
        Some(pp)
            .filter(|_| can_stretch)
            .and_then(|pp| st.doc().and_then(|d| edge_hit(&m, &d.spec_sel, pp)))
    };
    // A drag is only reported once the pointer has moved a little, by
    // when it can have left an edge's few pixels: where the button went
    // down decides what the drag does, and where a shape starts.
    let pressed_at = ui.input(|i| i.pointer.press_origin());
    let hit = resp.hover_pos().and_then(edge_at);
    let mut stretching = ui.data(|x| x.get_temp::<Resize>(resize_id()));
    if resp.drag_started() {
        let at_press = pressed_at.or(resp.interact_pointer_pos()).and_then(edge_at);
        if let (Some((edges, band)), Some(d)) = (at_press, st.doc()) {
            if let Some((t0, t1, u0, u1)) = d.spec_sel.bounds() {
                let rz = Resize {
                    edges,
                    band,
                    orig: d.spec_sel.regions.clone(),
                    t0,
                    t1,
                    f0: m.frac(u0),
                    f1: m.frac(u1),
                };
                ui.data_mut(|x| x.insert_temp(resize_id(), rz.clone()));
                stretching = Some(rz);
            }
        }
    }
    if let Some(rz) = &stretching {
        if let Some(pp) = resp.interact_pointer_pos().filter(|_| resp.dragged()) {
            let regions = stretched(&m, rz, inside(pp));
            if let Some(d) = st.doc_mut() {
                d.spec_sel.regions = regions;
                d.spec_sel.bump();
            }
        }
        if resp.drag_stopped() || !resp.dragged() && !resp.drag_started() {
            ui.data_mut(|x| x.remove::<Resize>(resize_id()));
        }
        ui.ctx().set_cursor_icon(rz.edges.cursor());
        return Some(resp);
    }
    // Dragging inside the selection moves it.
    let in_sel = |pp: Pos2| {
        can_stretch
            && st.doc().is_some_and(|d| {
                let k = m.band_of(pp.y);
                d.spec_sel.covers(m.point(k, pp))
            })
    };
    let hover_in = resp.hover_pos().map(inside).is_some_and(in_sel);
    let mut moving = ui.data(|x| x.get_temp::<Move>(move_id()));
    if resp.drag_started() && moving.is_none() {
        let at = pressed_at.filter(|p| sa.contains(*p)).or(resp.interact_pointer_pos());
        if let (Some(pp), Some(d)) = (at.map(inside).filter(|p| in_sel(*p)), st.doc()) {
            let k = m.band_of(pp.y);
            let p = m.point(k, pp);
            let mv = Move {
                band: k,
                orig: d.spec_sel.regions.clone(),
                t: p.t,
                hz: u_to_hz(p.u),
            };
            ui.data_mut(|x| x.insert_temp(move_id(), mv.clone()));
            moving = Some(mv);
        }
    }
    if let Some(mv) = &moving {
        if let Some(pp) = resp.interact_pointer_pos().filter(|_| resp.dragged()) {
            let to = m.point(mv.band, inside(pp));
            let regions = moved(mv, to, m.dur, m.ny);
            if let Some(d) = st.doc_mut() {
                d.spec_sel.regions = regions;
                d.spec_sel.bump();
            }
        }
        if resp.drag_stopped() || !resp.dragged() && !resp.drag_started() {
            ui.data_mut(|x| x.remove::<Move>(move_id()));
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        return Some(resp);
    }
    if resp.drag_started() {
        if let Some(pp) = pressed_at
            .filter(|p| sa.contains(*p))
            .or(resp.interact_pointer_pos())
        {
            let pp = inside(pp);
            let k = m.band_of(pp.y);
            let p = m.point(k, pp);
            let region = match tool {
                Tool::BoxSelect => Region::Box { a: p, b: p },
                Tool::LassoSelect => Region::Lasso(vec![p]),
                _ => {
                    let (rt, ru) = m.brush_radius(k, pp, brush_r);
                    Region::Brush {
                        pts: vec![p],
                        rt,
                        ru,
                        erase,
                    }
                }
            };
            let d = st.doc_mut().unwrap();
            if tool == Tool::SpotRepair || (!shift && !erase) {
                d.spec_sel.clear();
            }
            d.spec_sel.push(region);
            d.sel = None;
            let base = d.spec_sel.regions.len() - 1;
            let harmonics = if tool == Tool::SpotRepair {
                HARM_OFF
            } else {
                st.harmonics
            };
            ui.data_mut(|x| {
                x.insert_temp(
                    drag_id(),
                    Drag {
                        band: k,
                        tool,
                        last: pp,
                        base,
                        harmonics,
                    },
                )
            });
        }
    }
    let drag: Option<Drag> = ui.data(|x| x.get_temp(drag_id()));
    if let (Some(mut g), Some(pp)) = (drag, resp.interact_pointer_pos().map(inside)) {
        if resp.dragged() {
            let p = m.point(g.band, pp);
            let spacing = match g.tool {
                Tool::LassoSelect => 3.0,
                _ => (brush_r / 3.0).max(1.5),
            };
            let far = (pp - g.last).length() >= spacing;
            let ny = m.ny;
            let d = st.doc_mut().unwrap();
            let mut grew = false;
            match (g.tool, d.spec_sel.regions.get_mut(g.base)) {
                (Tool::BoxSelect, Some(Region::Box { b, .. })) => {
                    *b = p;
                    grew = true;
                }
                (_, Some(Region::Lasso(v))) if far => {
                    v.push(p);
                    grew = true;
                }
                (_, Some(Region::Brush { pts, .. })) if far => {
                    pts.push(p);
                    grew = true;
                }
                _ => {}
            }
            if grew {
                d.spec_sel.bump();
                d.spec_sel.regrow(g.base, g.harmonics, ny);
                if g.tool != Tool::BoxSelect {
                    g.last = pp;
                    ui.data_mut(|x| x.insert_temp(drag_id(), g));
                }
            }
        }
    }
    if resp.drag_stopped() {
        if let Some(g) = drag {
            ui.data_mut(|x| x.remove::<Drag>(drag_id()));
            let d = st.doc_mut().unwrap();
            if d.spec_sel.regions.get(g.base).is_some_and(|r| !r.usable()) {
                // Nothing drawn: neither it nor its harmonics stay.
                d.spec_sel.truncate(g.base);
            } else {
                d.spec_sel.finish(g.base, g.harmonics);
            }
            if !d.spec_sel.adds_anything() {
                // Erased to nothing (or only erase strokes): no selection.
                d.spec_sel.clear();
            }
            if g.tool == Tool::SpotRepair && !d.spec_sel.is_empty() {
                // Healed with whatever the Spectral Repair window last had.
                crate::spectral_repair::spot(st);
            }
        }
    }
    if resp.clicked() && !shift {
        if let Some(pp) = resp.interact_pointer_pos() {
            let t = m.point(0, pp).t;
            let d = st.doc_mut().unwrap();
            d.spec_sel.clear();
            d.sel = None;
            st.set_cursor(t);
            if st.is_playing() {
                st.play();
            }
        }
    }
    if let Some(hp) = resp.hover_pos() {
        if hp.x < sa.right() - SCALE_W || hit.is_some() || hover_in || !st.spec.zoomed() {
            let icon = match hit {
                Some((e, _)) if drag.is_none() => e.cursor(),
                _ if drag.is_none() && hover_in => egui::CursorIcon::Grab,
                _ => egui::CursorIcon::Crosshair,
            };
            ui.ctx().set_cursor_icon(icon);
        }
    }
    Some(resp)
}

/// The draggable divider between the waveform and the spectrum, at `y`
/// across `body`. Sets [`State::spec_split`].
pub fn divider(ui: &mut egui::Ui, st: &mut State, body: Rect, y: f32) {
    let r = Rect::from_min_max(pos2(body.left(), y - 3.0), pos2(body.right(), y + 3.0));
    let resp = ui.interact(r, egui::Id::new("af2-spec-divider"), Sense::drag());
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    if resp.dragged() {
        if let Some(pp) = resp.interact_pointer_pos() {
            st.spec_split = ((pp.y - body.top()) / body.height().max(1.0)).clamp(0.1, 0.9);
        }
    }
    if resp.double_clicked() {
        st.spec_split = 0.5;
    }
    let col = if resp.hovered() || resp.dragged() {
        ca(st.theme.accent, 200)
    } else {
        ca(st.theme.border, 220)
    };
    let p = ui.painter_at(r);
    p.line_segment(
        [pos2(body.left(), y), pos2(body.right(), y)],
        Stroke::new(2.0_f32, col),
    );
    let mid = body.center().x;
    p.line_segment(
        [pos2(mid - 14.0, y), pos2(mid + 14.0, y)],
        Stroke::new(3.0_f32, col),
    );
}

// ------------------------------------------------------------ drawing

/// Draws the selection in every band of the spectrum `sa`, the channel
/// names on the scale, and the brush outline under the pointer.
pub fn draw(ui: &egui::Ui, st: &State, sa: Rect, p: &egui::Painter) {
    let Some(m) = mapper(st, sa) else { return };
    let d = st.doc().unwrap();
    let th = &st.theme;
    // (Band names are the frequency scale's headings, drawn with it.)
    if !d.spec_sel.is_empty() {
        let tex = selection_texture(ui, st, &m);
        let stretchable = st.spec_tool().is_some_and(|t| t != Tool::SpotRepair);
        let bounds = d.spec_sel.bounds();
        for k in 0..m.bands {
            // Only the channels switched on (soloed) are edited, so only
            // they show the selection.
            if !d.chans.is_on(k) {
                continue;
            }
            let r = m.band_rect(k);
            let pc = p.with_clip_rect(r.intersect(p.clip_rect()));
            let s = Stroke::new(1.0_f32, ca(th.selection, 230));
            if let Some((tex, outline, (ta, tb))) = &tex {
                // The picture covers its own stretch of time.
                let ir = Rect::from_min_max(pos2(m.x(*ta), r.top()), pos2(m.x(*tb), r.bottom()));
                pc.image(
                    tex.id(),
                    ir,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                // One outline around everything selected: shapes that
                // overlap share it.
                let at = |q: Pos2| pos2(ir.left() + q.x * ir.width(), ir.top() + q.y * ir.height());
                let lines: Vec<egui::Shape> = outline
                    .iter()
                    .map(|[a, b]| egui::Shape::line_segment([at(*a), at(*b)], s))
                    .collect();
                pc.extend(lines);
            }
            // Handles on the outline's edges and corners to stretch it.
            if let (true, Some((t0, t1, u0, u1))) = (stretchable, bounds) {
                let (x0, x1) = (m.x(t0), m.x(t1));
                let (y0, y1) = (m.y(k, u1), m.y(k, u0));
                let (xm, ym) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
                for (x, y) in [
                    (x0, y0),
                    (xm, y0),
                    (x1, y0),
                    (x1, ym),
                    (x1, y1),
                    (xm, y1),
                    (x0, y1),
                    (x0, ym),
                ] {
                    let h = Rect::from_center_size(pos2(x, y), vec2(5.0, 5.0));
                    pc.rect_filled(h, 0.0, ca(th.selection, 230));
                    pc.rect_stroke(h, 0.0, Stroke::new(1.0_f32, ca(th.background, 200)));
                }
            }
        }
    }
    if matches!(st.spec_tool(), Some(Tool::BrushSelect | Tool::SpotRepair)) {
        if let Some(hp) = ui.ctx().pointer_hover_pos() {
            if sa.contains(hp) && (hp.x < sa.right() - SCALE_W || !st.spec.zoomed()) {
                // Alt (erase): the outline in the second accent, with a
                // minus sign in it.
                let erasing = st.spec_tool() == Some(Tool::BrushSelect) && ui.input(|i| i.modifiers.alt);
                let col = if erasing { th.accent_alt } else { th.selection };
                p.circle_stroke(hp, st.brush_px / 2.0, Stroke::new(1.0_f32, ca(col, 220)));
                if erasing {
                    let r = st.brush_px / 4.0;
                    p.line_segment(
                        [hp - vec2(r, 0.0), hp + vec2(r, 0.0)],
                        Stroke::new(1.0_f32, ca(col, 220)),
                    );
                }
            }
        }
    }
}

/// The outline of a mask (`cols` x `rows`, row 0 at the top) as line
/// segments, in 0..1 across and down. Marching squares through the cells'
/// centres: one outline around everything set, however many shapes made
/// it, with corners cut at 45 degrees.
pub fn outline(mask: &[f32], cols: usize, rows: usize) -> Vec<[Pos2; 2]> {
    let on = |c: isize, r: isize| {
        c >= 0
            && r >= 0
            && (c as usize) < cols
            && (r as usize) < rows
            && mask[r as usize * cols + c as usize] > 0.0
    };
    let (w, h) = (cols as f32, rows as f32);
    let mut out = Vec::new();
    for r in -1..rows as isize {
        for c in -1..cols as isize {
            let idx = (on(c, r) as u8) << 3
                | (on(c + 1, r) as u8) << 2
                | (on(c + 1, r + 1) as u8) << 1
                | on(c, r + 1) as u8;
            if idx == 0 || idx == 15 {
                continue;
            }
            let (x, y) = (c as f32, r as f32);
            let top = pos2((x + 1.0) / w, (y + 0.5) / h);
            let right = pos2((x + 1.5) / w, (y + 1.0) / h);
            let bottom = pos2((x + 1.0) / w, (y + 1.5) / h);
            let left = pos2((x + 0.5) / w, (y + 1.0) / h);
            let mut seg = |a: Pos2, b: Pos2| out.push([a, b]);
            match idx {
                1 | 14 => seg(left, bottom),
                2 | 13 => seg(bottom, right),
                3 | 12 => seg(left, right),
                4 | 11 => seg(top, right),
                6 | 9 => seg(top, bottom),
                7 | 8 => seg(left, top),
                5 => {
                    seg(top, right);
                    seg(left, bottom);
                }
                _ => {
                    // 10
                    seg(left, top);
                    seg(bottom, right);
                }
            }
        }
    }
    out
}

/// The picture, its outline, and the time span (seconds) it covers.
type SelectionPicture = (egui::TextureHandle, std::sync::Arc<Vec<[Pos2; 2]>>, (f64, f64));

/// The selection, rasterised at half the screen's resolution for one band,
/// and its outline.
fn selection_texture(ui: &egui::Ui, st: &State, m: &Mapper) -> Option<SelectionPicture> {
    let d = st.doc()?;
    // Over a window of time that moves only every half view (the view and
    // as much again either side, cut to the selection), so scrolling and
    // playback following the playhead don't rebuild it every frame.
    let (t0, t1, _, _) = d.spec_sel.bounds()?;
    let len = m.view.len.max(1e-9);
    let step = len / 2.0;
    let ws = ((m.view.start - len) / step).floor() * step;
    let px_s = m.area.width() as f64 / len;
    let pad = 4.0 / px_s.max(1e-9);
    let (wa, wb) = ((t0 - pad).max(ws), (t1 + pad).min(ws + 3.0 * len));
    if wb <= wa {
        return None;
    }
    let cols = (((wb - wa) * px_s / 2.0) as usize).clamp(8, 4096);
    let rows = ((m.band_h() / 2.0) as usize).clamp(8, 1024);
    let key = format!(
        "{}|{}|{}|{}|{}|{:?}|{}|{}|{:?}",
        d.id,
        d.spec_sel.version,
        wa,
        wb,
        len,
        m.spec,
        cols,
        rows,
        (st.theme.selection, st.theme.selection_alpha),
    );
    let id = egui::Id::new("af2-spec-sel-tex");
    let kept = ui
        .ctx()
        .data(|x| x.get_temp::<(String, egui::TextureHandle, std::sync::Arc<Vec<[Pos2; 2]>>)>(id));
    if let Some((k, tex, lines)) = &kept {
        if *k == key {
            return Some((tex.clone(), lines.clone(), (wa, wb)));
        }
    }
    let times: Vec<f64> = (0..cols)
        .map(|c| wa + (c as f64 + 0.5) / cols as f64 * (wb - wa))
        .collect();
    // Rows top first: high frequencies.
    let us: Vec<f64> = (0..rows)
        .map(|r| {
            let frac = 1.0 - (r as f64 + 0.5) / rows as f64;
            hz_to_u(m.spec.freq_at(frac, m.ny))
        })
        .collect();
    let mask = rasterise(&d.spec_sel.regions, &times, &us);
    let [r, g, b] = st.theme.selection;
    let a = (st.theme.selection_alpha as f32 * 1.4).clamp(40.0, 150.0) as u8;
    let mut img = egui::ColorImage::new([cols, rows], Color32::TRANSPARENT);
    for (i, v) in mask.iter().enumerate() {
        if *v > 0.0 {
            img.pixels[i] = Color32::from_rgba_unmultiplied(r, g, b, a);
        }
    }
    // The same texture updated, never one made and dropped between two
    // paints (wgpu panics on a texture freed before it is drawn).
    let tex = match kept {
        Some((_, mut tex, _)) => {
            tex.set(img, egui::TextureOptions::LINEAR);
            tex
        }
        None => ui
            .ctx()
            .load_texture("spectral-selection", img, egui::TextureOptions::LINEAR),
    };
    let lines = std::sync::Arc::new(outline(&mask, cols, rows));
    ui.ctx()
        .data_mut(|x| x.insert_temp(id, (key, tex.clone(), lines.clone())));
    Some((tex, lines, (wa, wb)))
}

/// The small floating bar over a selection: its actions.
pub fn action_bar(ui: &egui::Ui, st: &mut State, sa: Rect) {
    let dragging = ui.data(|x| x.get_temp::<Drag>(drag_id())).is_some();
    let Some(m) = mapper(st, sa) else { return };
    let Some((_, t1, _, u1)) = st.doc().and_then(|d| d.spec_sel.bounds()) else {
        return;
    };
    if dragging || st.spec_tool() == Some(Tool::SpotRepair) {
        return;
    }
    let busy = st.spectral_job.is_some();
    // (max then min: never panics on a small editor.)
    let x = m
        .x(t1)
        .min(sa.right() - SCALE_W - 4.0)
        .max(sa.left() + 300.0);
    let y = m.y(0, u1).max(sa.top() + 30.0).min(sa.bottom());
    let mut pick: Option<(Action, &str)> = None;
    let mut clear = false;
    let mut play_now = false;
    egui::Area::new(egui::Id::new("af2-spec-bar"))
        .order(egui::Order::Foreground)
        .pivot(Align2::RIGHT_BOTTOM)
        .fixed_pos(pos2(x, y - 4.0))
        .constrain_to(sa)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if ui
                        .add(egui::Button::new(tr("▶ Play")).small())
                        .on_hover_text(tr("Play Selected Area: just these sounds, from the selection's start to its end"))
                        .clicked()
                    {
                        play_now = true;
                    }
                    for (label, tip, act, name) in ACTIONS {
                        if ui
                            .add_enabled(!busy, egui::Button::new(label).small())
                            .on_hover_text(tip)
                            .clicked()
                        {
                            pick = Some((act, name));
                        }
                    }
                    if ui
                        .add(egui::Button::new("✕").small())
                        .on_hover_text(tr("Clear the spectral selection"))
                        .clicked()
                    {
                        clear = true;
                    }
                });
            });
        });
    if let Some((a, name)) = pick {
        run(st, a, name, false);
    }
    if play_now {
        play_selected_area(st);
    }
    if clear {
        if let Some(d) = st.doc_mut() {
            d.spec_sel.clear();
        }
    }
}

/// (bar label, tooltip, action, menu and undo name).
const ACTIONS: [(&str, &str, Action, &str); 4] = [
    (
        "−12 dB",
        "Reduce Selected Area 12 dB",
        Action::Gain(0.251_188_643_150_958),
        "Reduce Selected Area 12 dB",
    ),
    (
        "−24 dB",
        "Reduce Selected Area 24 dB",
        Action::Gain(0.063_095_734_448_019_3),
        "Reduce Selected Area 24 dB",
    ),
    (
        "Remove",
        "Remove Selected Area",
        Action::Gain(0.0),
        "Remove Selected Area",
    ),
    (
        "Repair",
        "Fill the area from the level just before and after it",
        Action::Repair,
        "Repair",
    ),
];

/// The Delete key with a spectral selection: Remove Selected Area, as
/// the bar's Remove button. False when there is no spectral selection
/// (Delete then does its usual job).
pub fn delete_key(st: &mut State) -> bool {
    let has = st.mode == crate::state::Mode::Waveform
        && st.doc().is_some_and(|d| !d.spec_sel.is_empty());
    if !has {
        return false;
    }
    if st.spectral_job.is_none() {
        let (_, _, act, name) = ACTIONS[2];
        run(st, act, name, false);
    }
    true
}

/// Effects > Spectrum.
pub fn effects_submenu(ui: &mut egui::Ui, st: &mut State) {
    let has = st.doc().is_some_and(|d| !d.spec_sel.is_empty()) && st.spectral_job.is_none();
    let why = "Make a spectral selection first (Box, Lasso or Brush Select)";
    if ui
        .add_enabled(has, egui::Button::new(tr("Play Selected Area")))
        .on_disabled_hover_text(why)
        .clicked()
    {
        play_selected_area(st);
        ui.close_menu();
    }
    ui.separator();
    for (_, _, act, name) in ACTIONS {
        if ui
            .add_enabled(has, egui::Button::new(name))
            .on_disabled_hover_text(why)
            .clicked()
        {
            run(st, act, name, false);
            ui.close_menu();
        }
    }
    ui.separator();
    if ui
        .add_enabled(
            st.doc().is_some(),
            egui::Button::new(tr("Spot Repair Tool")),
        )
        .on_hover_text(tr(
            "Paint over a sound in the spectrum; it is repaired when you let go",
        ))
        .clicked()
    {
        st.choose_tool(Tool::SpotRepair);
        ui.close_menu();
    }
    crate::spectral_repair::menu_item(ui, st);
}

// ------------------------------------------------------------ colours

/// Spectrogram Colors, for the spectrum's right-click menu: the theme's
/// gradient, or two colours blended around the colour wheel.
pub fn colors_menu(ui: &mut egui::Ui, st: &mut State) {
    ui.menu_button(tr("Spectrogram Colors"), |ui| {
        if ui
            .radio(st.spec_colors.is_none(), tr("Theme Colors"))
            .clicked()
        {
            st.spec_colors = None;
        }
        if ui
            .radio(
                st.spec_colors.is_some(),
                tr("Two Colors (around the wheel)"),
            )
            .clicked()
            && st.spec_colors.is_none()
        {
            st.spec_colors = Some(theme_pair(&st.theme));
        }
        if let Some(pair) = &mut st.spec_colors {
            ui.horizontal(|ui| {
                ui.color_edit_button_srgb(&mut pair[0]);
                ui.label(tr("Quiet"));
            });
            ui.horizontal(|ui| {
                ui.color_edit_button_srgb(&mut pair[1]);
                ui.label(tr("Loud"));
            });
            if ui.button(tr("Swap")).clicked() {
                pair.swap(0, 1);
            }
            if ui.button(tr("Theme Defaults")).clicked() {
                *pair = theme_pair(&st.theme);
            }
        }
    });
}

/// The two colours a theme suggests: a dark one from low in its spectrum
/// gradient and its loudest colour (a light theme's gradient, which runs
/// pale to dark, turned round so quiet is still the dark end).
pub fn theme_pair(th: &crate::theme::Theme) -> [[u8; 3]; 2] {
    let s = dark_first(&th.spectrum);
    match s.len() {
        0 => [[20, 0, 60], [255, 240, 120]],
        1 => [[0, 0, 0], s[0]],
        2 => [s[0], s[1]],
        n => [s[1], s[n - 1]],
    }
}

/// Blends `a` to `b` by `f`, hue going forward around the wheel.
pub fn wheel_blend(a: [u8; 3], b: [u8; 3], f: f32) -> [u8; 3] {
    use egui::ecolor::Hsva;
    let ha = Hsva::from(Color32::from_rgb(a[0], a[1], a[2]));
    let hb = Hsva::from(Color32::from_rgb(b[0], b[1], b[2]));
    let f = f.clamp(0.0, 1.0);
    let dh = (hb.h - ha.h).rem_euclid(1.0);
    let h = (ha.h + dh * f).rem_euclid(1.0);
    let c = Color32::from(Hsva::new(
        h,
        ha.s + (hb.s - ha.s) * f,
        ha.v + (hb.v - ha.v) * f,
        1.0,
    ));
    [c.r(), c.g(), c.b()]
}

/// 256 spectrogram colours, quiet to loud, from the chosen colours.
pub fn color_lut(st: &State) -> Vec<[u8; 3]> {
    match st.spec_colors {
        Some([a, b]) => (0..256)
            .map(|i| wheel_blend(a, b, i as f32 / 255.0))
            .collect(),
        None => theme_ramp(&quiet_on_ground(&st.theme)),
    }
}

/// The theme's spectrum stops, darkest first, with silence taking half its
/// hue from the editor's ground: a deep shade of the theme (plum on a
/// pink one) rather than a black slab.
pub fn quiet_on_ground(th: &crate::theme::Theme) -> Vec<[u8; 3]> {
    let mut s = dark_first(&th.spectrum);
    if s.len() >= 2 {
        let g = th.wave_background;
        s[0] = [0, 1, 2].map(|k| ((u16::from(s[0][k]) + u16::from(g[k])) / 2) as u8);
    }
    s
}

/// sRGB 0..255 to linear light 0..1.
fn to_linear(u: u8) -> f32 {
    let x = u as f32 / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

/// Linear light 0..1 to sRGB 0..255.
fn from_linear(x: f32) -> u8 {
    let x = x.clamp(0.0, 1.0);
    let s = if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Relative luminance (0..1) of linear-light channels.
fn luminance_lin(l: [f32; 3]) -> f32 {
    0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2]
}

/// CIE lightness L* (0..100) of an sRGB colour: how light it looks.
pub fn lightness(c: [u8; 3]) -> f32 {
    let y = luminance_lin(c.map(to_linear));
    if y > 0.008_856 {
        116.0 * y.cbrt() - 16.0
    } else {
        903.3 * y
    }
}

/// The luminance with lightness `l` (inverse of [`lightness`]).
fn luminance_of(l: f32) -> f32 {
    let l = l.clamp(0.0, 100.0);
    if l > 8.0 {
        ((l + 16.0) / 116.0).powi(3)
    } else {
        l / 903.3
    }
}

/// A theme's spectrum stops, darkest end first (light themes list theirs
/// pale to dark).
fn dark_first(stops: &[[u8; 3]]) -> Vec<[u8; 3]> {
    let mut s = stops.to_vec();
    if s.len() >= 2 && lightness(s[0]) > lightness(s[s.len() - 1]) {
        s.reverse();
    }
    s
}

/// Silence is at most this light (L*), so it reads as dark on any theme.
const QUIET_L: f32 = 16.0;
/// The loudest colour is at least this light.
const LOUD_L: f32 = 65.0;

/// 256 spectrogram colours from a theme's spectrum stops, quiet to loud:
/// the theme's hues, but always dark for silence rising to bright for
/// loud, with lightness climbing steadily the whole way (a light theme's
/// pale-to-dark gradient is turned round, and a stop that would dip is
/// lifted). Each colour keeps its hue and is only darkened or lightened
/// to its place on the ramp.
pub fn theme_ramp(stops: &[[u8; 3]]) -> Vec<[u8; 3]> {
    let s = if stops.len() >= 2 {
        dark_first(stops)
    } else {
        vec![[0, 0, 0], [255, 255, 255]]
    };
    let n = s.len();
    // The lightness each stop should have: its own, but rising, starting
    // dark and ending bright.
    let mut want: Vec<f32> = s.iter().map(|&c| lightness(c)).collect();
    want[0] = want[0].min(QUIET_L);
    for i in 1..n {
        want[i] = want[i].max(want[i - 1] + 1.0);
    }
    want[n - 1] = want[n - 1].max(LOUD_L);
    let top = want[n - 1];
    if top > 97.0 {
        // Pushed past white: squeeze back under it, still rising.
        let lo = want[0];
        for w in &mut want {
            *w = lo + (*w - lo) * (97.0 - lo) / (top - lo);
        }
    }
    (0..256)
        .map(|i| {
            let t = i as f32 / 255.0 * (n - 1) as f32;
            let k = (t.floor() as usize).min(n - 2);
            let f = t - k as f32;
            let (a, b) = (s[k], s[k + 1]);
            let hue = [0, 1, 2].map(|j| a[j] as f32 + (b[j] as f32 - a[j] as f32) * f);
            let l = want[k] + (want[k + 1] - want[k]) * f;
            with_lightness(hue, l)
        })
        .collect()
}

/// `c` (sRGB 0..255, fractional) darkened toward black or lightened toward
/// white until its lightness is `l`.
fn with_lightness(c: [f32; 3], l: f32) -> [u8; 3] {
    let lin = c.map(|x| to_linear(x.round().clamp(0.0, 255.0) as u8));
    let y = luminance_lin(lin);
    let target = luminance_of(l);
    let out = if y < 1e-6 {
        [target; 3]
    } else if target <= y {
        lin.map(|x| x * target / y)
    } else {
        let k = (target - y) / (1.0 - y).max(1e-6);
        lin.map(|x| x + (1.0 - x) * k)
    };
    out.map(from_linear)
}

// ---------------------------------------------------------------- jobs

/// A spectral edit running in the background.
pub struct SpecJob {
    pub doc: DocId,
    /// The document's version when the edit started.
    pub version: u64,
    pub label: String,
    pub clear_after: bool,
    progress: Arc<AtomicU32>,
    rx: Receiver<Option<AudioBuffer>>,
}

/// How far the running spectral edit is, 0..1.
pub fn progress(st: &State) -> Option<f32> {
    st.spectral_job
        .as_ref()
        .map(|j| f32::from_bits(j.progress.load(Ordering::Relaxed)))
}

/// The edit itself: every channel, one at a time.
#[cfg(test)]
pub fn process(
    buf: &AudioBuffer,
    regions: &[Region],
    fft: usize,
    action: Action,
    progress: &mut dyn FnMut(f32),
) -> Option<AudioBuffer> {
    let all: Vec<usize> = (0..buf.num_channels()).collect();
    process_on(buf, regions, fft, action, &all, progress)
}

/// The edit on the channels `on` only (those switched on, or soloed);
/// the others keep their audio.
pub fn process_on(
    buf: &AudioBuffer,
    regions: &[Region],
    fft: usize,
    action: Action,
    on: &[usize],
    progress: &mut dyn FnMut(f32),
) -> Option<AudioBuffer> {
    let grid = edit_grid(regions, buf.rate as f64, buf.frames(), fft)?;
    let nch = on.len().max(1);
    let mut out = buf.clone();
    let mut changed = false;
    for (i, &ch) in on.iter().enumerate() {
        if ch >= buf.num_channels() {
            continue;
        }
        let mut p = |f: f32| progress((i as f32 + f) / nch as f32);
        if let Some((first, seg)) = edit_channel(&buf.channels[ch], &grid, action, &mut p) {
            out.channels[ch][first..first + seg.len()].copy_from_slice(&seg);
            changed = true;
        }
    }
    changed.then_some(out)
}

/// The edit as a series of passes, each (frame size, action) on the
/// result of the one before. None when no pass changed anything.
pub fn process_passes(
    buf: &AudioBuffer,
    regions: &[Region],
    passes: &[(usize, Action)],
    on: &[usize],
    progress: &mut dyn FnMut(f32),
) -> Option<AudioBuffer> {
    let n = passes.len().max(1) as f32;
    let mut cur: Option<AudioBuffer> = None;
    for (i, &(fft, action)) in passes.iter().enumerate() {
        let src = cur.as_ref().unwrap_or(buf);
        let mut p = |f: f32| progress((i as f32 + f) / n);
        if let Some(b) = process_on(src, regions, fft, action, on, &mut p) {
            cur = Some(b);
        }
    }
    cur
}

/// The frame size spectral edits (and effects kept to a spectral
/// selection) use.
pub fn edit_fft(st: &State) -> usize {
    st.spec.fft.clamp(512, 8192)
}

/// Effects, the level knob and the demixers on a file with a spectral
/// selection: they work on its stretch of time and only what its shapes
/// cover is kept from their result.
impl crate::state::Doc {
    /// The spectral selection effects keep to: its shapes, while the
    /// spectral display is open and the selection selects something.
    pub fn spectral_area(&self) -> Option<&[Region]> {
        (self.spectral && self.spec_sel.adds_anything()).then_some(&self.spec_sel.regions[..])
    }

    /// Where an effect works: with a spectral selection, its stretch of
    /// time with a frame to spare either side (for the shapes' soft edges
    /// and the effect's own tails); otherwise the time selection, or the
    /// whole file.
    pub fn fx_target(&self, fft: usize) -> af2_core::Range {
        let span = self.spectral_area().and(self.spec_sel.bounds());
        let Some((t0, t1, _, _)) = span else {
            return self.target();
        };
        let rate = self.buf.rate as f64;
        let len = self.buf.frames() as i64;
        let a = ((t0 * rate).floor() as i64 - fft as i64).clamp(0, len) as usize;
        let b = ((t1 * rate).ceil() as i64 + fft as i64).clamp(0, len) as usize;
        af2_core::Range::new(a.min(b), b)
    }

    /// The file with `out`, an effect's result for `r`, put in. With a
    /// spectral selection only what its shapes cover comes from `out`
    /// (soft-edged as the spectral edits are, on the channels switched
    /// on); the rest stays the original exactly. None when, with a
    /// spectral selection, the effect changed the length or channels.
    pub fn fx_merge(&self, r: af2_core::Range, out: &AudioBuffer, fft: usize) -> Option<AudioBuffer> {
        let mut b = (*self.buf).clone();
        let Some(regions) = self.spectral_area() else {
            b.replace(r, out);
            return Some(b);
        };
        if out.frames() != r.len() || out.num_channels() != b.num_channels() {
            return None;
        }
        let Some(grid) = edit_grid(regions, b.rate as f64, b.frames(), fft) else {
            return Some(b);
        };
        let mut proc = b.clone();
        proc.replace(r, out);
        for ch in self.chans.on() {
            let (Some(orig), Some(wet)) = (self.buf.channels.get(ch), proc.channels.get(ch)) else {
                continue;
            };
            // Each without the area: the original keeps that, and the
            // effect's result gives back only the area.
            let none = &mut |_| {};
            let ro = edit_channel(orig, &grid, Action::Gain(0.0), none);
            let rw = edit_channel(wet, &grid, Action::Gain(0.0), none);
            let (Some((first, ro)), Some((first_w, rw))) = (ro, rw) else {
                continue;
            };
            debug_assert_eq!((first, ro.len()), (first_w, rw.len()));
            let dst = &mut b.channels[ch];
            for (i, (o, w)) in ro.iter().zip(&rw).enumerate() {
                dst[first + i] = o + wet[first + i] - w;
            }
        }
        Some(b)
    }
}

/// Starts `action` on the current document's spectral selection. The
/// result lands as one undoable edit named `label`.
pub fn run(st: &mut State, action: Action, label: &str, clear_after: bool) {
    let fft = edit_fft(st);
    let Some(d) = st.doc() else {
        st.error(tr("Open a file in the Waveform editor first."));
        return;
    };
    if d.spec_sel.is_empty() {
        st.toast(tr(
            "Make a spectral selection first (Box, Lasso or Brush Select).",
        ));
        return;
    }
    let regions = d.spec_sel.regions.clone();
    start(st, regions, vec![(fft, action)], label, clear_after);
}

/// Starts `passes` (see [`process_passes`]) on `regions` of the current
/// document, in the background. The result lands as one undoable edit
/// named `label`; `clear_after` then drops the spectral selection.
pub fn start(
    st: &mut State,
    regions: Vec<Region>,
    passes: Vec<(usize, Action)>,
    label: &str,
    clear_after: bool,
) {
    if st.spectral_job.is_some() {
        st.error(tr("A spectral edit is already running."));
        return;
    }
    let Some(d) = st.doc() else {
        st.error(tr("Open a file in the Waveform editor first."));
        return;
    };
    let buf = d.buf.clone();
    let on = d.chans.on();
    let (doc, version) = (d.id, d.version);
    let progress = Arc::new(AtomicU32::new(0));
    let p2 = progress.clone();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let r = process_passes(&buf, &regions, &passes, &on, &mut |f| {
            p2.store(f.to_bits(), Ordering::Relaxed)
        });
        let _ = tx.send(r);
    });
    st.spectral_job = Some(SpecJob {
        doc,
        version,
        label: label.to_string(),
        clear_after,
        progress,
        rx,
    });
}

/// Picks up a finished spectral edit (called every frame).
pub fn poll(st: &mut State) {
    let Some(job) = &st.spectral_job else { return };
    let r = match job.rx.try_recv() {
        Ok(r) => r,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => {
            st.spectral_job = None;
            st.error(tr("The spectral edit stopped unexpectedly."));
            return;
        }
    };
    let job = st.spectral_job.take().unwrap();
    let Some(buf) = r else {
        st.toast(tr("Nothing in the spectral selection to change."));
        return;
    };
    let Some(d) = st.docs.iter_mut().find(|d| d.id == job.doc) else {
        return;
    };
    if d.version != job.version {
        st.error(tr(
            "The file changed during the spectral edit, so it was not applied.",
        ));
        return;
    }
    d.set_buffer_on(&job.label, buf);
    if job.clear_after {
        d.spec_sel.clear();
    }
}

// ----------------------------------------------------------- audition

/// What the Waveform editor plays while there is a spectral selection:
/// only the selected sounds (time, frequencies and the channels switched
/// on), rendered in the background. Playback treats the selection's time
/// span as the play range (looping with Loop Playback).
pub struct SpecPlay {
    /// Document, its version, the selection's version, channels on, frame size.
    key: (DocId, u64, u64, u64, usize),
    rx: Option<Receiver<AudioBuffer>>,
    buf: Option<Arc<AudioBuffer>>,
}

/// What plays for a spectral selection, from the program's point of view.
pub enum Audition {
    /// No spectral selection: play the file.
    None,
    /// Rendering: play silence for now (never the whole file).
    Pending,
    /// The selected sounds alone, the file's length, silent elsewhere.
    Ready(Arc<AudioBuffer>, u64),
}

/// `buf` with only what the selection covers kept, on the channels in
/// `on`: the original minus the original with the selection removed, so
/// Lasso and Brush shapes follow their mask with the same soft edges
/// the edits use. Everything else is silent.
pub fn isolate(buf: &AudioBuffer, regions: &[Region], fft: usize, on: &[usize]) -> AudioBuffer {
    let mut out = AudioBuffer::new(buf.rate, buf.num_channels(), buf.frames());
    let Some(grid) = edit_grid(regions, buf.rate as f64, buf.frames(), fft) else {
        return out;
    };
    for &ch in on {
        let Some(src) = buf.channels.get(ch) else {
            continue;
        };
        if let Some((first, removed)) = edit_channel(src, &grid, Action::Gain(0.0), &mut |_| {}) {
            for (i, r) in removed.iter().enumerate() {
                out.channels[ch][first + i] = src[first + i] - r;
            }
        }
    }
    out
}

/// The spectral selection's time span in the current file (the play range).
/// Plays the spectral selection's stretch of time, its sounds alone (as
/// playback with a spectral selection always is), from its start to its
/// end. The time selection becomes that stretch.
pub fn play_selected_area(st: &mut State) {
    let Some((a, b)) = time_span(st) else { return };
    if st.is_playing() {
        st.stop();
    }
    if let Some(d) = st.doc_mut() {
        d.sel = Some((a, b));
        d.cursor = a;
    }
    st.play();
}

pub fn time_span(st: &State) -> Option<(f64, f64)> {
    let d = st.doc()?;
    let (t0, t1, _, _) = d.spec_sel.bounds()?;
    let dur = d.duration();
    let (a, b) = (t0.clamp(0.0, dur), t1.clamp(0.0, dur));
    (b - a > 1e-6).then_some((a, b))
}

/// Keeps the audition render up to date (called with every program
/// check). At most one render runs; a newer selection waits for it.
pub fn audition(st: &mut State) -> Audition {
    // Spectral Repair's Compare, while its window is open.
    if let Some(a) = crate::spectral_repair::audition(st) {
        return a;
    }
    let fft = st.spec.fft.clamp(512, 8192);
    let Some(d) = st.doc().filter(|d| !d.spec_sel.is_empty()) else {
        st.spec_play = None;
        return Audition::None;
    };
    let key = (d.id, d.version, d.spec_sel.version, d.chans.on_mask(), fft);
    if let Some(p) = &mut st.spec_play {
        if let Some(rx) = &p.rx {
            match rx.try_recv() {
                Ok(b) => {
                    p.buf = Some(Arc::new(b));
                    p.rx = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => p.rx = None,
            }
        }
        if p.key == key {
            return match &p.buf {
                Some(b) => Audition::Ready(b.clone(), key.2),
                None => Audition::Pending,
            };
        }
        if p.rx.is_some() {
            // An older render is still going: let it finish first.
            return Audition::Pending;
        }
    }
    let Some(d) = st.doc() else {
        return Audition::None;
    };
    let (buf, regions, on) = (d.buf.clone(), d.spec_sel.regions.clone(), d.chans.on());
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(isolate(&buf, &regions, fft, &on));
    });
    st.spec_play = Some(SpecPlay {
        key,
        rx: Some(rx),
        buf: None,
    });
    Audition::Pending
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_edges_move_a_box_and_stretch_other_shapes() {
        let pt = |t, f: f64| SPoint { t, u: hz_to_u(f) };
        let mut sel = SpecSel::default();
        sel.push(Region::Box { a: pt(0.1, 1000.0), b: pt(0.5, 4000.0) });
        let (lo, hi) = sel.freq_edges().unwrap();
        assert!((lo - 1000.0).abs() < 1e-6 && (hi - 4000.0).abs() < 1e-6);
        let v = sel.version;
        sel.set_freq_edges(200.0, 8000.0);
        assert_ne!(sel.version, v, "the picture redraws");
        let (lo, hi) = sel.freq_edges().unwrap();
        assert!((lo - 200.0).abs() < 1e-6 && (hi - 8000.0).abs() < 1e-6, "{lo} {hi}");
        // Time is left alone.
        let (t0, t1, _, _) = sel.bounds().unwrap();
        assert_eq!((t0, t1), (0.1, 0.5));
        // A brush stroke with a box: the whole selection fits the edges.
        sel.push(Region::Brush { pts: vec![pt(0.2, 500.0)], rt: 0.01, ru: 0.2, erase: false });
        sel.set_freq_edges(100.0, 10_000.0);
        let (lo, hi) = sel.freq_edges().unwrap();
        assert!((lo - 100.0).abs() < 1e-6 && (hi - 10_000.0).abs() < 1e-6, "{lo} {hi}");
    }

    /// Lightness never drops as the level rises, and silence is dark and
    /// loud bright, on every built-in theme (light ones too).
    fn assert_rising(name: &str, ramp: &[[u8; 3]]) {
        let ls: Vec<f32> = ramp.iter().map(|&c| lightness(c)).collect();
        for w in ls.windows(2) {
            // Rounding to whole sRGB steps may wobble a hair.
            assert!(w[1] >= w[0] - 0.6, "{name}: {} then {}", w[0], w[1]);
        }
        assert!(ls[0] <= QUIET_L + 1.0, "{name}: silence at L* {}", ls[0]);
        assert!(ls[255] >= LOUD_L - 1.0, "{name}: loud at L* {}", ls[255]);
        assert!(ls[192] > ls[64] + 15.0, "{name}: {} vs {}", ls[64], ls[192]);
    }

    #[test]
    fn spectrogram_lightness_rises_with_level_on_every_theme() {
        let all = crate::theme::Theme::builtins();
        let pastel = all
            .iter()
            .find(|t| t.name.contains("Mall Pastel"))
            .expect("Mall Pastel '95 is built in");
        // Its stops run pale to dark; the ramp turns them round.
        assert!(lightness(pastel.spectrum[0]) > lightness(*pastel.spectrum.last().unwrap()));
        assert_rising(&pastel.name, &theme_ramp(&pastel.spectrum));
        for t in &all {
            assert_rising(&t.name, &theme_ramp(&t.spectrum));
        }
        // Odd stops: one that dips in the middle, none at all.
        assert_rising(
            "dip",
            &theme_ramp(&[[10, 10, 40], [250, 250, 250], [60, 0, 60], [255, 200, 0]]),
        );
        assert_rising("none", &theme_ramp(&[]));
        // The suggested two colours start dark too.
        let [q, l] = theme_pair(pastel);
        assert!(lightness(q) < lightness(l), "{q:?} {l:?}");
    }

    #[test]
    fn isolate_keeps_only_the_selected_band_and_channels() {
        let rate = 48_000u32;
        let n = rate as usize;
        // 200 Hz + 5 kHz on both channels.
        let tone = |f: f64, i: usize| (std::f64::consts::TAU * f * i as f64 / rate as f64).sin();
        let ch: Vec<f32> = (0..n)
            .map(|i| (0.4 * tone(200.0, i) + 0.4 * tone(5000.0, i)) as f32)
            .collect();
        let buf = AudioBuffer {
            rate,
            channels: vec![af2_core::Chan::from(ch.clone()), af2_core::Chan::from(ch)],
        };
        // A box 0.25..0.75 s around 3.5..7 kHz.
        let sel = [Region::Box {
            a: SPoint {
                t: 0.25,
                u: hz_to_u(3500.0),
            },
            b: SPoint {
                t: 0.75,
                u: hz_to_u(7000.0),
            },
        }];
        let out = isolate(&buf, &sel, 2048, &[0]);
        // Right channel off: silent.
        assert!(out.channels[1].iter().all(|v| *v == 0.0));
        // Outside the time span: silent.
        assert!(out.channels[0][..4000].iter().all(|v| v.abs() < 1e-6));
        assert!(out.channels[0][n - 4000..].iter().all(|v| v.abs() < 1e-6));
        // In the middle: the 5 kHz tone alone (correlates with it, not 200 Hz).
        let mid = 20_000..28_000;
        let corr = |f: f64| {
            mid.clone()
                .map(|i| out.channels[0][i] as f64 * tone(f, i))
                .sum::<f64>()
                / mid.len() as f64
        };
        assert!(corr(5000.0) > 0.15, "5 kHz kept: {}", corr(5000.0));
        assert!(corr(200.0).abs() < 0.02, "200 Hz gone: {}", corr(200.0));
    }

    fn mapper(spec: SpecView, bands: usize) -> Mapper {
        Mapper {
            area: Rect::from_min_size(pos2(0.0, 100.0), vec2(1000.0, 400.0)),
            bands,
            view: View {
                start: 0.0,
                len: 10.0,
            },
            spec,
            ny: 24_000.0,
            dur: 10.0,
        }
    }

    impl Mapper {
        fn screen(&self, k: usize, p: SPoint) -> Pos2 {
            pos2(self.x(p.t), self.y(k, p.u))
        }
    }

    fn sp(t: f64, hz: f64) -> SPoint {
        SPoint { t, u: hz_to_u(hz) }
    }

    #[test]
    fn overlapping_shapes_share_one_outline() {
        // Two 6x4 boxes on a 12x8 grid, overlapping in the middle.
        let (cols, rows) = (12, 8);
        let mut mask = vec![0.0f32; cols * rows];
        for r in 2..6 {
            for c in 2..8 {
                mask[r * cols + c] = 1.0;
            }
            for c in 5..11 {
                mask[r * cols + c] = 1.0;
            }
        }
        let segs = outline(&mask, cols, rows);
        assert!(!segs.is_empty());
        // No outline runs through the overlap (columns 5 to 7, rows 3 to 4).
        for [a, b] in &segs {
            let mid = pos2(
                (a.x + b.x) / 2.0 * cols as f32,
                (a.y + b.y) / 2.0 * rows as f32,
            );
            let inside = mid.x > 5.5 && mid.x < 7.5 && mid.y > 3.0 && mid.y < 5.0;
            assert!(!inside, "a line inside the overlap at {mid:?}");
        }
        // Closed: every end point is shared by exactly two segments.
        let key = |p: Pos2| ((p.x * 1000.0).round() as i32, (p.y * 1000.0).round() as i32);
        let mut count = std::collections::HashMap::new();
        for [a, b] in &segs {
            *count.entry(key(*a)).or_insert(0) += 1;
            *count.entry(key(*b)).or_insert(0) += 1;
        }
        assert!(count.values().all(|n| *n == 2));
    }

    #[test]
    fn harmonics_sit_at_whole_multiples() {
        let set = |ks: &[u32]| ks.iter().fold(0u64, |s, k| s | (1u64 << k));
        // 200 to 220 Hz: centre 210 Hz, 20 Hz tall.
        let r = Region::Box {
            a: sp(1.0, 200.0),
            b: sp(2.0, 220.0),
        };
        // Just the 3rd and 5th (not the 2nd or 4th).
        let h = harmonics_of(&r, set(&[1, 3, 5]), 24_000.0);
        assert_eq!(h.iter().map(|(k, _)| *k).collect::<Vec<_>>(), vec![3, 5]);
        for (k, reg) in &h {
            let (t0, t1, u0, u1) = reg.bounds().unwrap();
            let n = *k as f64;
            assert_eq!((t0, t1), (1.0, 2.0), "same time");
            // A copy: the same 20 Hz, its middle at k x 210 Hz.
            assert!(
                (u_to_hz(u0) - (210.0 * n - 10.0)).abs() < 1e-6,
                "{k}: {}",
                u_to_hz(u0)
            );
            assert!(
                (u_to_hz(u1) - (210.0 * n + 10.0)).abs() < 1e-6,
                "{k}: {}",
                u_to_hz(u1)
            );
        }
        // All: up to the top of the spectrum, no further.
        assert_eq!(
            harmonics_of(&r, HARM_ALL, 24_000.0).len(),
            62,
            "2nd to 63rd"
        );
        assert_eq!(
            harmonics_of(&r, HARM_ALL, 2_000.0).len(),
            8,
            "up to 9 x 210 + 10 Hz"
        );
        // Off: none.
        assert!(harmonics_of(&r, HARM_OFF, 24_000.0).is_empty());
        let mut sel = SpecSel::default();
        sel.push(r.clone());
        sel.regrow(0, set(&[1, 2, 3]), 24_000.0);
        assert_eq!(sel.regions.len(), 3);
        sel.regrow(0, set(&[1, 2, 3]), 24_000.0);
        assert_eq!(sel.regions.len(), 3, "regrowing replaces, never piles up");
        // Without the 1st, only the copies stay once drawn.
        sel.finish(0, set(&[2, 3]));
        assert_eq!(sel.regions.len(), 2);
        // And changing the set later finds the drawn shape again from a copy.
        sel.set_harmonics(set(&[1, 4]), 24_000.0);
        assert_eq!(sel.regions.len(), 2);
        let (_, _, u0, u1) = sel.regions[0].bounds().unwrap();
        assert!((u_to_hz(u0) - 200.0).abs() < 1e-6 && (u_to_hz(u1) - 220.0).abs() < 1e-6);
    }

    #[test]
    fn dragging_an_edge_stretches_the_whole_selection() {
        let m = mapper(SpecView::default(), 1);
        let orig = vec![
            Region::Box {
                a: sp(2.0, 500.0),
                b: sp(4.0, 1000.0),
            },
            Region::Box {
                a: sp(3.0, 2000.0),
                b: sp(6.0, 3000.0),
            },
        ];
        let mut sel = SpecSel::default();
        for r in &orig {
            sel.push(r.clone());
        }
        let (t0, t1, u0, u1) = sel.bounds().unwrap();
        // The right edge, where it is on screen.
        let mid_y = (m.y(0, u0) + m.y(0, u1)) / 2.0;
        let (e, band) = edge_hit(&m, &sel, pos2(m.x(t1), mid_y)).unwrap();
        assert!(e.r && !e.l && !e.t && !e.b);
        let rz = Resize {
            edges: e,
            band,
            orig: orig.clone(),
            t0,
            t1,
            f0: m.frac(u0),
            f1: m.frac(u1),
        };
        // Dragged to 8 s: every shape stretches in time from the left edge.
        let out = stretched(&m, &rz, pos2(m.x(8.0), mid_y));
        let b0 = out[0].bounds().unwrap();
        let b1 = out[1].bounds().unwrap();
        assert!(
            (b0.0 - 2.0).abs() < 1e-9 && (b0.1 - 5.0).abs() < 1e-6,
            "{b0:?}"
        );
        assert!((b1.1 - 8.0).abs() < 1e-6, "{b1:?}");
        // Frequencies untouched.
        assert!((u_to_hz(b0.2) - 500.0).abs() < 1e-3 && (u_to_hz(b1.3) - 3000.0).abs() < 1e-3);
        // A corner moves both ways; the top edge only the height.
        let (e, _) = edge_hit(&m, &sel, pos2(m.x(t0), m.y(0, u1))).unwrap();
        assert!(e.l && e.t);
        let top = Resize {
            edges: Edges {
                t: true,
                ..Edges::default()
            },
            ..rz
        };
        let out = stretched(&m, &top, pos2(m.x(5.0), m.y(0, hz_to_u(6000.0))));
        let all = out
            .iter()
            .filter_map(Region::bounds)
            .fold((f64::MAX, f64::MIN), |a, b| (a.0.min(b.2), a.1.max(b.3)));
        assert!(
            (u_to_hz(all.1) - 6000.0).abs() < 30.0,
            "top {}",
            u_to_hz(all.1)
        );
        assert!((u_to_hz(all.0) - 500.0).abs() < 1e-3, "bottom stays");
        // Nowhere near: no edge.
        assert!(edge_hit(&m, &sel, pos2(m.x(3.0), m.y(0, hz_to_u(700.0)))).is_none());
    }

    #[test]
    fn axis_round_trip() {
        for f in [0.0, 20.0, 440.0, 1000.0, 12_345.0, 24_000.0] {
            assert!((u_to_hz(hz_to_u(f)) - f).abs() < 1e-6);
        }
    }

    #[test]
    fn rasterises_box_lasso_and_brush() {
        let times: Vec<f64> = (0..10).map(|i| i as f64).collect();
        let us: Vec<f64> = (0..10).map(|i| i as f64).collect();
        let p = |t, u| SPoint { t, u };
        let b = rasterise(
            &[Region::Box {
                a: p(2.5, 6.5),
                b: p(5.5, 3.5),
            }],
            &times,
            &us,
        );
        let on = |g: &[f32], t: usize, u: usize| g[u * 10 + t] > 0.5;
        assert!(on(&b, 3, 4) && on(&b, 5, 6) && !on(&b, 2, 4) && !on(&b, 3, 7));
        assert_eq!(b.iter().filter(|v| **v > 0.5).count(), 3 * 3);
        // A concave (L-shaped) lasso leaves its notch empty.
        let l = rasterise(
            &[Region::Lasso(vec![
                p(0.5, 0.5),
                p(8.5, 0.5),
                p(8.5, 3.5),
                p(3.5, 3.5),
                p(3.5, 8.5),
                p(0.5, 8.5),
            ])],
            &times,
            &us,
        );
        assert!(on(&l, 1, 1) && on(&l, 7, 2) && on(&l, 2, 7));
        assert!(!on(&l, 6, 6), "the notch of the L is outside");
        // A stroke from (1,5) to (8,5), radius 1.5: a band around u = 5.
        let s = rasterise(
            &[Region::Brush {
                pts: vec![p(1.0, 5.0), p(8.0, 5.0)],
                rt: 1.5,
                ru: 1.5,
                erase: false,
            }],
            &times,
            &us,
        );
        assert!(on(&s, 4, 5) && on(&s, 4, 4) && on(&s, 4, 6) && on(&s, 0, 5));
        assert!(!on(&s, 4, 7) && !on(&s, 4, 3) && !on(&s, 9, 7));
        // A diagonal stroke covers the cells along it.
        let d = rasterise(
            &[Region::Brush {
                pts: vec![p(1.0, 1.0), p(8.0, 8.0)],
                rt: 0.8,
                ru: 0.8,
                erase: false,
            }],
            &times,
            &us,
        );
        for i in 1..=8 {
            assert!(on(&d, i, i));
        }
        assert!(!on(&d, 1, 8) && !on(&d, 8, 1));
    }

    #[test]
    fn edit_grid_has_a_solid_middle_and_soft_edges() {
        let rate = 48_000.0;
        let r = Region::Box {
            a: SPoint {
                t: 0.5,
                u: hz_to_u(800.0),
            },
            b: SPoint {
                t: 1.0,
                u: hz_to_u(1600.0),
            },
        };
        let g = edit_grid(&[r], rate, 96_000, 2048).unwrap();
        let bin = |hz: f64| (hz * 2048.0 / rate).round() as usize;
        let frame = |t: f64| (t * rate / g.hop as f64).round() as i64;
        assert_eq!(g.at(frame(0.75), bin(1200.0)), 1.0);
        assert_eq!(g.at(frame(0.75), bin(3000.0)), 0.0);
        assert_eq!(g.at(frame(0.2), bin(1200.0)), 0.0);
        // Just past the top edge in frequency: partly in.
        let top = (1600.0 * 2048.0 / rate).floor() as usize;
        let w = g.at(frame(0.75), top + 2);
        assert!(w > 0.0 && w < 1.0, "{w}");
    }

    #[test]
    fn a_selection_survives_a_change_of_scale_and_zoom() {
        let mut spec = SpecView::default();
        let m = mapper(spec, 1);
        let a = m.point(0, pos2(200.0, 200.0));
        let b = m.point(0, pos2(400.0, 300.0));
        let (fa, fb) = (u_to_hz(a.u), u_to_hz(b.u));
        let sel = vec![Region::Box { a, b }];
        let before = edit_grid(&sel, 48_000.0, 480_000, 2048).unwrap();
        // Another scale and a frequency zoom: the shape keeps its
        // frequencies and the grid an edit uses is the same.
        spec.log_step = 0;
        spec.zoom(0.5, 3000.0, 24_000.0);
        let m2 = mapper(spec, 1);
        assert_ne!(m.y(0, a.u), m2.y(0, a.u));
        let back = m2.point(0, m2.screen(0, a));
        assert!((u_to_hz(back.u) - fa).abs() / fa < 1e-6);
        let back = m2.point(0, m2.screen(0, b));
        assert!((u_to_hz(back.u) - fb).abs() / fb < 1e-6);
        let after = edit_grid(&sel, 48_000.0, 480_000, 2048).unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn drags_clamp_to_the_band_they_started_in() {
        let spec = SpecView::default();
        let m = mapper(spec, 2);
        // Band 0 is y 100..300, band 1 is 300..500.
        assert_eq!(m.band_of(150.0), 0);
        assert_eq!(m.band_of(350.0), 1);
        assert_eq!(m.band_of(9999.0), 1);
        // The scale's ends (a bent scale starts a little above 0 Hz).
        let (lo, hi) = (spec.freq_at(0.0, 24_000.0), spec.freq_at(1.0, 24_000.0));
        // Past band 0's bottom (into band 1): band 0's lowest frequency.
        let p = m.point(0, pos2(500.0, 420.0));
        assert!((u_to_hz(p.u) - lo).abs() < 1e-6);
        // Above the top: its highest.
        let p = m.point(0, pos2(500.0, 20.0));
        assert!((u_to_hz(p.u) - hi).abs() < 1e-3);
        // Band 1 dragged above its top stops at its own top.
        let p = m.point(1, pos2(500.0, 150.0));
        assert!((u_to_hz(p.u) - hi).abs() < 1e-3);
        // Time clamps to the file.
        let p = m.point(1, pos2(-50.0, 400.0));
        assert_eq!(p.t, 0.0);
        // The same point shows at the same height in every band.
        let q = m.point(0, pos2(500.0, 180.0));
        assert!((m.y(1, q.u) - m.y(0, q.u) - m.band_h()).abs() < 1e-3);
    }

    #[test]
    fn edits_leave_the_channels_switched_off_alone() {
        let n = 48_000;
        let tone: Vec<f32> = (0..n)
            .map(|i| (i as f32 * 2.0 * std::f32::consts::PI * 1000.0 / 48_000.0).sin() * 0.5)
            .collect();
        let mut buf = AudioBuffer::new(48_000, 3, n);
        for ch in &mut buf.channels {
            ch.copy_from_slice(&tone);
        }
        let sel = vec![Region::Box {
            a: SPoint { t: 0.25, u: hz_to_u(500.0) },
            b: SPoint { t: 0.75, u: hz_to_u(2000.0) },
        }];
        // Only the middle channel (soloed) is edited.
        let out = process_on(&buf, &sel, 2048, Action::Gain(0.0), &[1], &mut |_| {}).unwrap();
        assert_eq!(out.channels[0], buf.channels[0]);
        assert_eq!(out.channels[2], buf.channels[2]);
        assert_ne!(out.channels[1], buf.channels[1]);
    }

    #[test]
    fn process_edits_every_channel_and_keeps_the_rest() {
        let rate = 48_000u32;
        let n = 96_000;
        let mut buf = AudioBuffer::new(rate, 2, n);
        for ch in 0..2 {
            for i in 0..n {
                let t = i as f64 / rate as f64;
                buf.channels[ch][i] = (0.3 * (2.0 * std::f64::consts::PI * 1000.0 * t).sin()
                    + 0.3 * (2.0 * std::f64::consts::PI * 7000.0 * t).sin())
                    as f32;
            }
        }
        let sel = [Region::Box {
            a: SPoint {
                t: 0.8,
                u: hz_to_u(700.0),
            },
            b: SPoint {
                t: 1.2,
                u: hz_to_u(1400.0),
            },
        }];
        let out = process(&buf, &sel, 2048, Action::Gain(0.0), &mut |_| {}).unwrap();
        for ch in 0..2 {
            // Far from the box: the very same samples.
            assert_eq!(&out.channels[ch][..20_000], &buf.channels[ch][..20_000]);
            assert_eq!(&out.channels[ch][80_000..], &buf.channels[ch][80_000..]);
            // In the box the 1 kHz tone is gone, the 7 kHz tone stays.
            let lvl = |x: &[f32], hz: f64| {
                let (mut s, mut c) = (0.0, 0.0);
                for (i, &v) in x.iter().enumerate().take(50_000).skip(46_000) {
                    let ph = 2.0 * std::f64::consts::PI * hz * i as f64 / rate as f64;
                    s += v as f64 * ph.sin();
                    c += v as f64 * ph.cos();
                }
                2.0 * f64::hypot(s, c) / 4000.0
            };
            assert!(lvl(&out.channels[ch], 1000.0) < 0.003);
            assert!((lvl(&out.channels[ch], 7000.0) - 0.3).abs() < 0.003);
        }
    }

    /// Two tones (1 kHz and 7 kHz) for two seconds, a box round the
    /// 1 kHz tone from 0.8 s to 1.2 s, spectral display open.
    fn two_tones_with_a_box() -> State {
        let rate = 48_000u32;
        let n = 96_000;
        let mut buf = AudioBuffer::new(rate, 2, n);
        for ch in 0..2 {
            for i in 0..n {
                let t = i as f64 / rate as f64;
                buf.channels[ch][i] = (0.3 * (2.0 * std::f64::consts::PI * 1000.0 * t).sin()
                    + 0.3 * (2.0 * std::f64::consts::PI * 7000.0 * t).sin())
                    as f32;
            }
        }
        let mut st = State::new();
        let id = st.add_doc("t.wav".into(), None, buf);
        st.current = Some(id);
        st.mode = crate::state::Mode::Waveform;
        let d = st.doc_mut().unwrap();
        d.spectral = true;
        d.spec_sel.push(Region::Box {
            a: SPoint { t: 0.8, u: hz_to_u(700.0) },
            b: SPoint { t: 1.2, u: hz_to_u(1400.0) },
        });
        st
    }

    /// The level of tone `hz` around the middle of the box (0.96 s to 1.04 s).
    fn level(x: &[f32], hz: f64) -> f64 {
        let (mut s, mut c) = (0.0, 0.0);
        for (i, &v) in x.iter().enumerate().take(50_000).skip(46_000) {
            let ph = 2.0 * std::f64::consts::PI * hz * i as f64 / 48_000.0;
            s += v as f64 * ph.sin();
            c += v as f64 * ph.cos();
        }
        2.0 * f64::hypot(s, c) / 4000.0
    }

    #[test]
    fn the_level_knob_changes_only_the_sounds_in_a_spectral_selection() {
        let mut st = two_tones_with_a_box();
        let before = st.doc().unwrap().buf.clone();
        assert!(crate::level_hud::apply(&mut st, -20.0 * 2f64.log10()));
        let d = st.doc().unwrap();
        assert_eq!(d.history.undo_label(), Some("Amplify -6.0 dB"));
        for ch in 0..2 {
            let x = &d.buf.channels[ch];
            assert!((level(x, 1000.0) - 0.15).abs() < 0.003, "{}", level(x, 1000.0));
            assert!((level(x, 7000.0) - 0.3).abs() < 0.003, "{}", level(x, 7000.0));
            // Away from the box: the very same samples.
            assert_eq!(&x[..30_000], &before.channels[ch][..30_000]);
            assert_eq!(&x[70_000..], &before.channels[ch][70_000..]);
        }
    }

    #[test]
    fn an_effect_on_a_spectral_selection_reaches_only_inside_it() {
        let st = two_tones_with_a_box();
        let d = st.doc().unwrap();
        let fft = edit_fft(&st);
        let r = d.fx_target(fft);
        // Its stretch of time, a frame to spare either side.
        assert_eq!((r.start, r.end), (38_400 - fft, 57_600 + fft));
        // An "effect" that silences everything it is given.
        let silent = AudioBuffer::new(48_000, 2, r.len());
        let b = d.fx_merge(r, &silent, fft).unwrap();
        for ch in 0..2 {
            assert!(level(&b.channels[ch], 1000.0) < 0.003);
            assert!((level(&b.channels[ch], 7000.0) - 0.3).abs() < 0.003);
            assert_eq!(&b.channels[ch][..30_000], &d.buf.channels[ch][..30_000]);
        }
        // One that changes the length can't keep to the shapes.
        let longer = AudioBuffer::new(48_000, 2, r.len() + 10);
        assert!(d.fx_merge(r, &longer, fft).is_none());
    }

    #[test]
    fn a_hidden_spectrum_or_no_shapes_means_the_usual_target() {
        let mut st = two_tones_with_a_box();
        st.doc_mut().unwrap().spectral = false;
        let d = st.doc().unwrap();
        assert!(d.spectral_area().is_none());
        assert_eq!(d.fx_target(2048), d.target());
    }

    #[test]
    fn wheel_blend_goes_forward_around_the_wheel() {
        // Red to blue going forward passes green; ends are exact.
        assert_eq!(wheel_blend([255, 0, 0], [0, 0, 255], 0.0), [255, 0, 0]);
        let end = wheel_blend([255, 0, 0], [0, 0, 255], 1.0);
        assert!(end[2] > 250 && end[0] < 5);
        let mid = wheel_blend([255, 0, 0], [0, 0, 255], 0.5);
        assert!(mid[1] > 200, "{mid:?}");
    }
}

#[cfg(test)]
mod drag_tests {
    use super::*;
    use egui::{pos2, vec2, Event, PointerButton};

    fn setup(harmonics: HarmSet) -> State {
        let mut st = State::new();
        let id = st.add_doc(
            "t.wav".into(),
            None,
            af2_core::AudioBuffer::new(48_000, 1, 48_000 * 10),
        );
        st.current = Some(id);
        st.mode = crate::state::Mode::Waveform;
        if let Some(d) = st.doc_mut() {
            d.view = View {
                start: 0.0,
                len: 10.0,
            };
        }
        st.tool = Tool::BoxSelect;
        st.harmonics = harmonics;
        st
    }

    const SA: Rect = Rect {
        min: pos2(0.0, 100.0),
        max: pos2(1000.0, 600.0),
    };

    fn frame(ctx: &egui::Context, st: &mut State, events: Vec<Event>) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |ui| {
                    overlay(ui, st, SA);
                });
        });
    }

    fn drag(ctx: &egui::Context, st: &mut State, from: Pos2, to: Pos2) {
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(ctx, st, vec![Event::PointerMoved(from)]);
        frame(ctx, st, vec![press(from, true)]);
        for k in 1..=10 {
            frame(
                ctx,
                st,
                vec![Event::PointerMoved(from + (to - from) * (k as f32 / 10.0))],
            );
        }
        frame(ctx, st, vec![press(to, false)]);
        frame(ctx, st, vec![]);
    }

    #[test]
    fn dragging_inside_moves_the_box_keeping_its_size_in_hz() {
        let ctx = egui::Context::default();
        let mut st = setup(HARM_OFF);
        drag(&ctx, &mut st, pos2(200.0, 560.0), pos2(400.0, 500.0));
        let before = st.doc().unwrap().spec_sel.clone();
        let (t0, t1, u0, u1) = before.bounds().unwrap();
        let span = u_to_hz(u1) - u_to_hz(u0);
        // Grab its middle and drag it right and up.
        let (x0, x1) = (200.0 + (t0 as f32 - 2.0) * 0.0, 400.0);
        let mid = pos2((x0 + x1) / 2.0, 530.0);
        drag(&ctx, &mut st, mid, mid + vec2(100.0, -250.0));
        let after = &st.doc().unwrap().spec_sel;
        assert_eq!(after.regions.len(), 1, "moved, not a new box");
        let (n0, n1, v0, v1) = after.bounds().unwrap();
        // One second later (100 px of 1000 over 10 s).
        assert!(((n0 - t0) - 1.0).abs() < 0.02 && ((n1 - t1) - 1.0).abs() < 0.02, "{t0} {n0}");
        // Higher, the same width in Hz, so a smaller box on this scale.
        assert!(v0 > u0);
        let span2 = u_to_hz(v1) - u_to_hz(v0);
        assert!((span2 - span).abs() < span * 1e-6, "{span} {span2}");
        assert!(v1 - v0 < u1 - u0);
    }

    #[test]
    fn a_box_reaches_behind_the_frequency_scale_and_its_edge_there_grabs() {
        let ctx = egui::Context::default();
        let mut st = setup(HARM_OFF);
        // Past the right edge: the box ends at the view's end (10 s), not
        // where the scale's numbers start.
        drag(&ctx, &mut st, pos2(800.0, 560.0), pos2(1100.0, 400.0));
        let (_, t1, _, _) = st.doc().unwrap().spec_sel.bounds().unwrap();
        assert!((t1 - 10.0).abs() < 0.02, "{t1}");
        // Its edge, under the numbers, is the selection's to grab.
        assert!(takes_pointer(&st, SA, pos2(998.0, 500.0)));
        drag(&ctx, &mut st, pos2(998.0, 500.0), pos2(900.0, 500.0));
        let (t0, t1, _, _) = st.doc().unwrap().spec_sel.bounds().unwrap();
        assert!((t1 - 9.0).abs() < 0.05 && (t0 - 8.0).abs() < 0.02, "{t0} {t1}");
    }

    #[test]
    fn a_moved_selection_stays_inside_the_file_and_the_spectrum() {
        let ctx = egui::Context::default();
        let mut st = setup(HARM_OFF);
        drag(&ctx, &mut st, pos2(200.0, 560.0), pos2(400.0, 500.0));
        let (t0, t1, _, _) = st.doc().unwrap().spec_sel.bounds().unwrap();
        drag(&ctx, &mut st, pos2(300.0, 530.0), pos2(-500.0, -400.0));
        let (n0, n1, _, v1) = st.doc().unwrap().spec_sel.bounds().unwrap();
        assert!(n0.abs() < 1e-9, "at the start: {n0}");
        assert!(((n1 - n0) - (t1 - t0)).abs() < 1e-9);
        assert!(u_to_hz(v1) <= 24_000.0 + 1e-3, "{}", u_to_hz(v1));
    }

    #[test]
    fn alt_with_the_brush_paints_the_selection_away() {
        let ctx = egui::Context::default();
        let mut st = setup(HARM_OFF);
        // A box first, then an Alt brush stroke through its middle.
        drag(&ctx, &mut st, pos2(200.0, 560.0), pos2(600.0, 400.0));
        st.tool = Tool::BrushSelect;
        st.brush_px = 30.0;
        let alt = egui::Modifiers { alt: true, ..Default::default() };
        let ev = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: alt,
        };
        let (from, to) = (pos2(400.0, 580.0), pos2(400.0, 380.0));
        let input = |events: Vec<Event>| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))),
            events,
            modifiers: alt,
            ..Default::default()
        };
        let mut run = |events: Vec<Event>| {
            let _ = ctx.run(input(events), |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::none())
                    .show(ctx, |ui| {
                        overlay(ui, &mut st, SA);
                    });
            });
        };
        run(vec![Event::PointerMoved(from)]);
        run(vec![ev(from, true)]);
        for k in 1..=10 {
            run(vec![Event::PointerMoved(from + (to - from) * (k as f32 / 10.0))]);
        }
        run(vec![ev(to, false)]);
        run(vec![]);
        let sel = &st.doc().unwrap().spec_sel;
        assert_eq!(sel.regions.len(), 2, "the box stays, the stroke is added");
        assert!(sel.regions[1].erases());
        // The middle column is cleared, the sides stay selected.
        let m = mapper(&st, SA).unwrap();
        let u = m.point(0, pos2(400.0, 480.0)).u;
        let times: Vec<f64> = [300.0, 400.0, 500.0]
            .iter()
            .map(|&x| m.point(0, pos2(x, 480.0)).t)
            .collect();
        let mask = rasterise(&sel.regions, &times, &[u]);
        assert_eq!(mask, vec![1.0, 0.0, 1.0]);
    }

    #[test]
    fn erasing_everything_leaves_no_selection() {
        let ctx = egui::Context::default();
        let mut st = setup(HARM_OFF);
        st.tool = Tool::BrushSelect;
        st.doc_mut().unwrap().spec_sel.push(Region::Brush {
            pts: vec![SPoint { t: 4.0, u: 7.0 }],
            rt: 0.1,
            ru: 0.1,
            erase: true,
        });
        assert!(!st.doc().unwrap().spec_sel.adds_anything());
        let _ = &ctx;
    }

    #[test]
    fn a_drawn_box_takes_its_harmonics() {
        let ctx = egui::Context::default();
        let mut st = setup(0b1110);
        drag(&ctx, &mut st, pos2(200.0, 560.0), pos2(400.0, 540.0));
        let n = st.doc().unwrap().spec_sel.regions.len();
        assert_eq!(n, 3, "the box and its 2nd and 3rd harmonics");
    }

    #[test]
    fn choosing_harmonics_after_drawing_applies_them() {
        let ctx = egui::Context::default();
        let mut st = setup(HARM_OFF);
        drag(&ctx, &mut st, pos2(200.0, 560.0), pos2(400.0, 540.0));
        assert_eq!(st.doc().unwrap().spec_sel.regions.len(), 1);
        st.doc_mut()
            .unwrap()
            .spec_sel
            .set_harmonics(0b11110, 24_000.0);
        assert_eq!(
            st.doc().unwrap().spec_sel.regions.len(),
            4,
            "the box and 3 harmonics"
        );
        st.doc_mut()
            .unwrap()
            .spec_sel
            .set_harmonics(0b110, 24_000.0);
        assert_eq!(st.doc().unwrap().spec_sel.regions.len(), 2, "fewer again");
        st.doc_mut()
            .unwrap()
            .spec_sel
            .set_harmonics(HARM_OFF, 24_000.0);
        assert_eq!(
            st.doc().unwrap().spec_sel.regions.len(),
            1,
            "back to what was drawn"
        );
    }

    #[test]
    fn dragging_an_edge_stretches_the_selection() {
        let ctx = egui::Context::default();
        let mut st = setup(HARM_OFF);
        drag(&ctx, &mut st, pos2(200.0, 400.0), pos2(400.0, 300.0));
        let (t0, t1, ..) = st.doc().unwrap().spec_sel.bounds().unwrap();
        // The right edge at x 400 (4 s), dragged to x 600.
        drag(&ctx, &mut st, pos2(400.0, 350.0), pos2(600.0, 350.0));
        let sel = &st.doc().unwrap().spec_sel;
        assert_eq!(sel.regions.len(), 1, "still one shape, not a new box");
        let (u0, u1, ..) = sel.bounds().unwrap();
        assert!((u0 - t0).abs() < 1e-6, "left edge stays: {t0} -> {u0}");
        assert!(u1 > t1 + 1.5, "right edge follows: {t1} -> {u1}");
    }
}
