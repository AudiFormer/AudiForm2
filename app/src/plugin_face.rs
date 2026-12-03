// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The device panel for a plug-in's generic controls (plug-ins with no
//! window of their own, and Generic Controls for any plug-in): a header
//! with the plug-in's name, maker, kind and format, then its parameters as
//! the built-in effects' knobs, switches and stepped buttons in a grid,
//! in sections worked out from the parameters' names, with a search box
//! for long lists.
//!
//! Plug-ins can have thousands of parameters, so the sections and the
//! rows are worked out once (again only when the list, the search or a
//! section's open state changes) and only the rows in view are laid out.
//!
//! The host gives each parameter its name, units, step count and default,
//! and its value as 0..1. VST plug-ins give no value text: their knobs read
//! in percent of the range and stepped controls by position. A plug-in that
//! words its values and names its sections (native plug-ins, through
//! [`Extra`]) shows its own text ("440 Hz", "Sawtooth") and sections.

use std::cell::RefCell;
use std::collections::HashMap;

use egui::{pos2, vec2, Align, Align2, Color32, FontId, Layout, Rect, RichText, Sense, Stroke};

use af2_vst3::protocol::ParamInfo;
use af2_vst3::Found;

use crate::i18n::{fill, tr};
use crate::theme::{c, ca, lerp, rgb, Theme};
use crate::widgets;

/// A grid cell, the knob in it and the gap under each row.
const CELL_W: f32 = 104.0;
const CELL_H: f32 = 86.0;
const ROW_GAP: f32 = 6.0;
const KNOB: f32 = 44.0;
/// A section heading's height (and the gap under it).
const HEAD_H: f32 = 22.0;
const HEAD_GAP: f32 = 4.0;
/// The narrowest panel (about as wide as the presets row above it).
const MIN_W: f32 = 344.0;
/// A search box from this many parameters.
pub const SEARCH_FROM: usize = 24;
/// Names are cut to this many letters (the whole name is in the tip).
const NAME_CHARS: usize = 15;
/// Sections come from names shared by at least this many parameters...
const MIN_GROUP: usize = 3;
/// ...and a section this big is split again by the next word.
const BIG_GROUP: usize = 48;
/// No sections for lists this short.
const FLAT_UP_TO: usize = 12;

// ------------------------------------------------------------ kinds

/// How a parameter is drawn.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// On or off (one step).
    Switch,
    /// A row of buttons, one per position (2 or 3 steps).
    Segments(u8),
    /// A knob that stops on each of `steps + 1` positions.
    Stepped(i32),
    /// A smooth knob.
    Knob,
}

pub fn kind(p: &ParamInfo) -> Kind {
    match p.steps {
        1 => Kind::Switch,
        2 | 3 => Kind::Segments(p.steps as u8 + 1),
        s if s > 3 => Kind::Stepped(s),
        _ => Kind::Knob,
    }
}

// ------------------------------------------------------------ sections

/// One section: its name (empty when the list has no sections), its
/// parameters (indices into the list) and how many leading words of
/// their names the section's name stands for.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub name: String,
    upper: String,
    lower: String,
    pub members: Vec<u32>,
    words: usize,
}

impl Group {
    fn new(name: String, members: Vec<u32>, words: usize) -> Group {
        Group {
            upper: name.to_uppercase(),
            lower: name.to_lowercase(),
            name,
            members,
            words,
        }
    }
}

fn is_sep(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '_' | ':' | '-' | '/' | '.' | '|' | '>')
}

/// The words of a name with where each one starts and ends.
fn words(s: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        let rest = &s[at..];
        let start = at + rest.find(|ch: char| !is_sep(ch))?;
        let end = s[start..].find(is_sep).map_or(s.len(), |e| start + e);
        at = end;
        Some((start, end))
    })
}

/// Word `n` of `s`, when more words follow it (so a section named by it
/// leaves each control something of its own).
fn word_with_rest(s: &str, n: usize) -> Option<&str> {
    let mut it = words(s).skip(n);
    let (a, b) = it.next()?;
    it.next().map(|_| &s[a..b])
}

/// Splits `members` by their word `depth`. None when that gives fewer
/// than two sections.
fn split(titles: &[&str], members: &[u32], depth: usize, prefix: &str) -> Option<Vec<Group>> {
    let mut count: HashMap<String, usize> = HashMap::new();
    for &m in members {
        if let Some(w) = word_with_rest(titles[m as usize], depth) {
            *count.entry(w.to_lowercase()).or_default() += 1;
        }
    }
    // Sections in the order their first parameter comes.
    let mut order: Vec<(String, String, Vec<u32>)> = Vec::new();
    let mut rest: Vec<u32> = Vec::new();
    let mut rest_at = usize::MAX;
    for (k, &m) in members.iter().enumerate() {
        let w = word_with_rest(titles[m as usize], depth);
        match w.filter(|w| {
            count
                .get(&w.to_lowercase())
                .is_some_and(|n| *n >= MIN_GROUP)
        }) {
            Some(w) => {
                let key = w.to_lowercase();
                match order.iter_mut().find(|g| g.0 == key) {
                    Some(g) => g.2.push(m),
                    None => order.push((key, w.to_string(), vec![m])),
                }
            }
            None => {
                rest_at = rest_at.min(k);
                rest.push(m);
            }
        }
    }
    let join = |w: &str| {
        if prefix.is_empty() {
            w.to_string()
        } else {
            format!("{prefix} {w}")
        }
    };
    if order.len() == 1 && rest.is_empty() {
        // All share this word: the next one tells them apart.
        let name = join(&order[0].1);
        return match split(titles, members, depth + 1, &name) {
            Some(v) => Some(v),
            None if depth == 0 => Some(vec![Group::new(name, members.to_vec(), depth + 1)]),
            None => None,
        };
    }
    if order.len() + usize::from(!rest.is_empty()) < 2 {
        return None;
    }
    let first = |g: &Vec<u32>| members.iter().position(|m| *m == g[0]).unwrap_or(0);
    let mut out: Vec<(usize, Group)> = order
        .into_iter()
        .map(|(_, w, list)| (first(&list), Group::new(join(&w), list, depth + 1)))
        .collect();
    if !rest.is_empty() {
        let name = if prefix.is_empty() {
            tr("General").to_string()
        } else {
            prefix.to_string()
        };
        out.push((rest_at, Group::new(name, rest, depth)));
    }
    out.sort_by_key(|g| g.0);
    Some(out.into_iter().map(|g| g.1).collect())
}

/// The sections of a parameter list, from the words their names share
/// ("Osc 1 Level", "Osc 1 Pitch" ... go under "Osc 1"). One unnamed
/// section for short lists and lists with nothing shared.
pub fn group(titles: &[&str]) -> Vec<Group> {
    let all: Vec<u32> = (0..titles.len() as u32).collect();
    if titles.len() <= FLAT_UP_TO {
        return vec![Group::new(String::new(), all, 0)];
    }
    let Some(top) = split(titles, &all, 0, "") else {
        return vec![Group::new(String::new(), all, 0)];
    };
    let mut out = Vec::with_capacity(top.len());
    for g in top {
        if g.members.len() > BIG_GROUP && g.words > 0 && g.words < 3 {
            if let Some(sub) = split(titles, &g.members, g.words, &g.name) {
                out.extend(sub);
                continue;
            }
        }
        out.push(g);
    }
    out
}

/// A control's name in its section: the section's words taken off the
/// front, cut short to fit under a knob.
pub fn short_name(title: &str, words_off: usize) -> String {
    let mut from = 0;
    if words_off > 0 {
        if let Some((_, end)) = words(title).nth(words_off - 1) {
            from = end;
        }
    }
    let mut s = title[from..].trim_start_matches(is_sep).trim_end();
    if s.is_empty() {
        s = title.trim();
    }
    if s.chars().count() > NAME_CHARS {
        let mut cut: String = s.chars().take(NAME_CHARS - 1).collect();
        cut.truncate(cut.trim_end().len());
        cut.push('…');
        cut
    } else {
        s.to_string()
    }
}

// ------------------------------------------------------------ the cache

#[derive(Clone, Copy, Debug)]
enum Row {
    Head { g: u32, n: u32, open: bool },
    Cells { from: u32, to: u32 },
}

/// One plug-in copy's panel: its controls and sections (built when the
/// list changes) and the rows for the search and open sections.
#[derive(Default)]
struct Face {
    sig: Option<u64>,
    params: Vec<ParamInfo>,
    lower: Vec<String>,
    short: Vec<String>,
    groups: Vec<Group>,
    filter: String,
    /// Sections opened or closed by hand.
    open: HashMap<u32, bool>,
    open_ver: u64,
    view: Option<(String, u64, usize)>,
    rows: Vec<Row>,
    /// Row tops, and the content's height last.
    tops: Vec<f32>,
    items: Vec<u32>,
    matches: usize,
}

impl Face {
    fn build(&mut self, sig: u64, params: Vec<ParamInfo>, sections: Option<&SectionFn<'_>>) {
        self.params = params.into_iter().filter(|p| !p.hidden).collect();
        let named: Option<Vec<String>> = sections
            .map(|f| self.params.iter().map(f).collect::<Vec<String>>())
            .filter(|names| names.iter().any(|n| !n.trim().is_empty()));
        self.groups = match &named {
            // The plug-in's own sections, in the order it lists them
            // (controls it leaves out of any come first).
            Some(names) => {
                let mut groups: Vec<Group> = Vec::new();
                for (k, n) in names.iter().enumerate() {
                    let n = if n.trim().is_empty() {
                        "General"
                    } else {
                        n.trim()
                    };
                    match groups.iter_mut().find(|g| g.name == n) {
                        Some(g) => g.members.push(k as u32),
                        None => groups.push(Group::new(n.to_string(), vec![k as u32], 0)),
                    }
                }
                if let Some(at) = groups.iter().position(|g| g.name == "General") {
                    let g = groups.remove(at);
                    groups.insert(0, g);
                }
                groups
            }
            None => {
                let titles: Vec<&str> = self.params.iter().map(|p| p.title.as_str()).collect();
                group(&titles)
            }
        };
        self.lower = self.params.iter().map(|p| p.title.to_lowercase()).collect();
        self.short = vec![String::new(); self.params.len()];
        for g in &self.groups {
            for &m in &g.members {
                self.short[m as usize] = short_name(&self.params[m as usize].title, g.words);
            }
        }
        self.sig = Some(sig);
        self.view = None;
    }

    fn default_open(&self, g: usize) -> bool {
        g == 0 || self.groups.len() <= 6 || self.params.len() <= 120
    }

    fn is_open(&self, g: usize) -> bool {
        self.open
            .get(&(g as u32))
            .copied()
            .unwrap_or_else(|| self.default_open(g))
    }

    /// The rows for the search and the open sections, `cols` across.
    fn layout(&mut self, cols: usize) {
        let fresh = self
            .view
            .as_ref()
            .is_some_and(|v| v.0 == self.filter && v.1 == self.open_ver && v.2 == cols);
        if fresh {
            return;
        }
        let needle = self.filter.trim().to_lowercase();
        let searching = !needle.is_empty();
        let headed = self.groups.len() > 1;
        self.rows.clear();
        self.items.clear();
        self.tops.clear();
        self.matches = 0;
        let mut y = 0.0;
        for (g, grp) in self.groups.iter().enumerate() {
            let in_name = searching && grp.lower.contains(&needle);
            let start = self.items.len();
            for &m in &grp.members {
                if !searching || in_name || self.lower[m as usize].contains(&needle) {
                    self.items.push(m);
                }
            }
            let n = self.items.len() - start;
            if n == 0 {
                continue;
            }
            self.matches += n;
            let open = searching || self.is_open(g);
            if headed {
                self.rows.push(Row::Head {
                    g: g as u32,
                    n: n as u32,
                    open,
                });
                self.tops.push(y);
                y += HEAD_H + HEAD_GAP;
            }
            if open {
                let mut k = start;
                while k < self.items.len() {
                    let to = (k + cols).min(self.items.len());
                    self.rows.push(Row::Cells {
                        from: k as u32,
                        to: to as u32,
                    });
                    self.tops.push(y);
                    y += CELL_H + ROW_GAP;
                    k = to;
                }
            } else {
                self.items.truncate(start);
            }
        }
        self.tops.push(y);
        self.view = Some((self.filter.clone(), self.open_ver, cols));
    }
}

thread_local! {
    static FACES: RefCell<HashMap<String, Face>> = RefCell::new(HashMap::new());
}

/// Forgets a plug-in copy's panel (its window closed for good).
#[allow(dead_code)]
pub fn forget(key: &str) {
    FACES.with(|f| f.borrow_mut().remove(key));
}

// ------------------------------------------------------------ colours

/// `fg`, or the theme's text colour when `fg` does not read on `bg`.
fn readable(fg: Color32, bg: Color32, th: &Theme) -> Color32 {
    if crate::mall_life::contrast(rgb(fg), rgb(bg)) >= 3.0 {
        fg
    } else {
        c(th.text)
    }
}

/// The panel's ground.
fn ground(th: &Theme) -> Color32 {
    lerp(th.panel_raised, th.background, 0.35)
}

// ------------------------------------------------------------ header

/// What the header says of the running copy.
pub enum Run {
    Running,
    Starting,
    Stopped,
}

fn info_key(target: u16, i: usize) -> egui::Id {
    egui::Id::new(("fx-info", target, i))
}

/// Whether an effect window shows its details (maker, delay, Generic
/// Controls): off until its "i" button is clicked.
pub fn info_shown(ctx: &egui::Context, target: u16, i: usize) -> bool {
    ctx.data(|d| d.get_temp::<bool>(info_key(target, i)))
        .unwrap_or(false)
}

/// The small "i" by an effect window's power button that shows or hides
/// its details.
pub fn info_button(ui: &mut egui::Ui, th: &Theme, target: u16, i: usize) {
    let on = info_shown(ui.ctx(), target, i);
    let (r, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
    let col = if on || resp.hovered() {
        c(th.accent)
    } else {
        c(th.text_dim)
    };
    let p = ui.painter();
    if on {
        p.circle_filled(r.center(), 7.5, ca(th.accent, 50));
    }
    p.circle_stroke(r.center(), 7.0, Stroke::new(1.2_f32, col));
    p.text(
        r.center(),
        egui::Align2::CENTER_CENTER,
        "i",
        FontId::proportional(11.0),
        col,
    );
    let tip = if on {
        tr("Hide plug-in details")
    } else {
        tr("Show plug-in details (maker, version, delay, Generic Controls)")
    };
    if resp.on_hover_text(tip).clicked() {
        ui.ctx()
            .data_mut(|d| d.insert_temp(info_key(target, i), !on));
    }
}

/// The plug-in's name, maker, kind and format, and whether it runs.
pub fn header(ui: &mut egui::Ui, th: &Theme, f: &Found, run: Run) {
    header_details(ui, th, f, run, true);
}

/// [`header`], with the maker, kind and version line only when `details`.
pub fn header_details(ui: &mut egui::Ui, th: &Theme, f: &Found, run: Run, details: bool) {
    let bg = c(th.panel);
    let accent = readable(c(th.accent), bg, th);
    let dim = readable(c(th.text_dim), bg, th);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(f.info.name.to_uppercase())
                .size(13.0)
                .strong()
                .extra_letter_spacing(2.0)
                .color(accent),
        );
        let format = if f.info.format == "Native" {
            "NATIVE"
        } else {
            f.format_name()
        };
        badge(ui, th, format, dim);
        match run {
            Run::Running => {
                ui.label(RichText::new(tr("Running")).color(accent));
            }
            Run::Starting => {
                ui.spinner();
                ui.label(tr("Starting..."));
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(200));
            }
            Run::Stopped => {
                ui.label(RichText::new(tr("Stopped")).color(readable(
                    Color32::from_rgb(230, 90, 80),
                    bg,
                    th,
                )));
            }
        }
    });
    if !details {
        return;
    }
    let kind = if f.info.instrument {
        f.instrument_kind()
            .unwrap_or_else(|| tr("Instrument").to_string())
    } else {
        f.category()
    };
    let kind = if kind == "Other" {
        tr("Other").to_string()
    } else {
        kind
    };
    let mut sub = f.maker();
    sub.push_str("  ·  ");
    sub.push_str(&kind);
    if !f.info.version.trim().is_empty() {
        sub.push_str("  ·  ");
        sub.push_str(f.info.version.trim());
    }
    ui.label(RichText::new(sub).size(11.0).color(dim));
}

/// A small framed word (the format).
fn badge(ui: &mut egui::Ui, th: &Theme, text: &str, col: Color32) {
    let font = FontId::monospace(9.5);
    let g = ui.painter().layout_no_wrap(text.to_string(), font, col);
    let (r, _) = ui.allocate_exact_size(g.size() + vec2(8.0, 4.0), Sense::hover());
    let p = ui.painter();
    let round = if th.bevel.is_some() { 0.0 } else { 3.0 };
    p.rect_stroke(r, round, Stroke::new(1.0_f32, ca(th.border, 230)));
    p.galley(r.center() - g.size() / 2.0, g, col);
}

// ------------------------------------------------------------ the panel

/// Where the panel's controls come from.
pub struct Source<'a> {
    /// The plug-in copy (the panel's search and sections are kept by it).
    pub key: &'a str,
    /// Changes when the parameter list may have changed.
    pub sig: u64,
    /// The parameter list (asked for only when `sig` changes).
    pub fetch: &'a dyn Fn() -> Vec<ParamInfo>,
    /// A parameter's value now, 0..1.
    pub value: &'a dyn Fn(&ParamInfo) -> f64,
}

/// What the user did this frame.
#[derive(Default, Debug)]
pub struct Out {
    /// A parameter moved (its id and new 0..1 value).
    pub changed: Option<(u32, f64)>,
    /// The gesture ended (a drag let go, a click, a typed value).
    pub released: bool,
    /// Parameters shown (all of them, or those the search finds).
    pub matches: usize,
    /// All the parameters there are.
    #[cfg_attr(not(test), allow(dead_code))]
    pub total: usize,
    /// The first cell drawn: its parameter and where (for tests).
    pub first: Option<(u32, Rect)>,
    /// The height the rows ask for (all of them, or as many as fit).
    #[cfg_attr(not(test), allow(dead_code))]
    pub view_h: f32,
    /// Every control's cell and the rectangle its content took (tests).
    #[cfg_attr(not(test), allow(dead_code))]
    pub cells: Vec<(u32, Rect, Rect)>,
}

/// Columns for `n` controls on a screen `screen_w` wide.
fn columns(n: usize, screen_w: f32) -> usize {
    let want = match n {
        0..=4 => n.max(1),
        5..=12 => 4,
        13..=40 => 5,
        _ => 6,
    };
    let room = ((screen_w - 120.0) / CELL_W).floor().max(2.0) as usize;
    want.min(room).max(1)
}

/// A value (0..1) as the plug-in words it ("440 Hz"); None to fall back.
pub type TextFn<'a> = dyn Fn(&ParamInfo, f64) -> Option<String> + 'a;
/// The section a control sits in, as the plug-in names it.
pub type SectionFn<'a> = dyn Fn(&ParamInfo) -> String + 'a;

/// What some plug-ins say beyond the parameter list (native plug-ins
/// say both).
#[derive(Default, Clone, Copy)]
pub struct Extra<'a> {
    /// Value text: shown on knobs, stepped controls and in tips.
    pub text: Option<&'a TextFn<'a>>,
    /// Sections by name, in place of the ones worked out from names.
    pub sections: Option<&'a SectionFn<'a>>,
}

/// The device panel: the search row, then the sections and controls.
#[cfg(test)]
pub fn panel(ui: &mut egui::Ui, th: &Theme, src: &Source) -> Out {
    panel_with(ui, th, src, Extra::default())
}

/// [`panel`] for a plug-in that words its values or names its sections.
pub fn panel_with(ui: &mut egui::Ui, th: &Theme, src: &Source, extra: Extra) -> Out {
    let mut face = FACES
        .with(|f| f.borrow_mut().remove(src.key))
        .unwrap_or_default();
    if face.sig != Some(src.sig) {
        face.build(src.sig, (src.fetch)(), extra.sections);
    }
    let out = draw(ui, th, src, &mut face, extra);
    FACES.with(|f| f.borrow_mut().insert(src.key.to_string(), face));
    out
}

fn draw(ui: &mut egui::Ui, th: &Theme, src: &Source, face: &mut Face, extra: Extra) -> Out {
    let mut out = Out {
        total: face.params.len(),
        ..Default::default()
    };
    let bg = ground(th);
    let dim = readable(c(th.text_dim), bg, th);
    if face.params.is_empty() {
        ui.label(RichText::new(tr("No controls to show.")).color(c(th.text_dim)));
        return out;
    }
    let screen = ui.ctx().screen_rect();
    let cols = columns(face.params.len(), screen.width());
    let w = (cols as f32 * CELL_W).max(MIN_W);
    let cell_w = w / cols as f32;
    let headed = face.groups.len() > 1;
    let uid = egui::Id::new(("vst-face", src.key));

    let square = th.bevel.is_some();
    egui::Frame::none()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, ca(th.border, 220)))
        .rounding(if square { 0.0 } else { 6.0 })
        .inner_margin(egui::Margin::same(10.0))
        .show(ui, |ui| {
            ui.set_width(w);
            if face.params.len() > SEARCH_FROM || headed {
                ui.horizontal(|ui| {
                    if face.params.len() > SEARCH_FROM {
                        ui.label(RichText::new(tr("Find")).color(dim));
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut face.filter)
                                .id(uid.with("find"))
                                .desired_width(150.0),
                        );
                        if r.changed() {
                            face.view = None;
                        }
                        if !face.filter.is_empty()
                            && ui.small_button("✕").on_hover_text(tr("Clear")).clicked()
                        {
                            face.filter.clear();
                            face.view = None;
                        }
                    }
                    let n = face.params.len();
                    let text = if face.filter.trim().is_empty() {
                        fill(tr("{0} controls"), &[&n])
                    } else {
                        fill(tr("{0} of {1} controls"), &[&face.matches, &n])
                    };
                    ui.label(RichText::new(text).size(10.5).color(dim));
                    if headed && face.filter.trim().is_empty() {
                        if ui.small_button(tr("Open All")).clicked() {
                            for g in 0..face.groups.len() {
                                face.open.insert(g as u32, true);
                            }
                            face.open_ver += 1;
                        }
                        if ui.small_button(tr("Close All")).clicked() {
                            for g in 0..face.groups.len() {
                                face.open.insert(g as u32, false);
                            }
                            face.open_ver += 1;
                        }
                    }
                });
                ui.add_space(6.0);
            }
            face.layout(cols);
            out.matches = face.matches;
            if face.matches == 0 {
                ui.label(RichText::new(tr("Nothing found.")).color(dim));
                return;
            }
            let total_h = face.tops.last().copied().unwrap_or(0.0);
            let max_h = view_height(face, screen.height());
            out.view_h = total_h.min(max_h);
            let mut toggle: Option<u32> = None;
            // The scroll area asks for its rows' height (up to `max_h`)
            // even in a window still smaller than that: the window grows
            // to it. Left to shrink, it would stay at the window's first
            // size and cut the rows off.
            egui::ScrollArea::vertical()
                .id_salt(uid.with("scroll"))
                .max_height(max_h)
                .min_scrolled_height(out.view_h)
                .auto_shrink([true, true])
                .show_viewport(ui, |ui, vp| {
                    let origin = ui.max_rect().min;
                    ui.set_width(w);
                    ui.set_height(total_h);
                    let n_rows = face.rows.len();
                    let first = face.tops[..n_rows]
                        .partition_point(|t| *t <= vp.min.y)
                        .saturating_sub(1);
                    for r in first..n_rows {
                        let top = face.tops[r];
                        if top > vp.max.y {
                            break;
                        }
                        let at = origin + vec2(0.0, top);
                        match face.rows[r] {
                            Row::Head { g, n, open } => {
                                let grp = &face.groups[g as usize];
                                if section_head(
                                    ui,
                                    th,
                                    uid.with(("head", g)),
                                    at,
                                    w,
                                    &grp.upper,
                                    n,
                                    open,
                                ) {
                                    toggle = Some(g);
                                }
                            }
                            Row::Cells { from, to } => {
                                // The section's body behind its rows.
                                let band = Rect::from_min_size(at, vec2(w, CELL_H + ROW_GAP));
                                if headed {
                                    ui.painter().rect_filled(band, 0.0, ca(th.background, 45));
                                }
                                for (col, k) in (from..to).enumerate() {
                                    let m = face.items[k as usize] as usize;
                                    let p = &face.params[m];
                                    let cell = Rect::from_min_size(
                                        at + vec2(col as f32 * cell_w, 0.0),
                                        vec2(cell_w, CELL_H),
                                    );
                                    if out.first.is_none() {
                                        out.first = Some((p.id, cell));
                                    }
                                    let cur = (src.value)(p).clamp(0.0, 1.0);
                                    let text = extra.text.map(|t| move |v: f64| t(p, v));
                                    let text =
                                        text.as_ref().map(|t| t as &dyn Fn(f64) -> Option<String>);
                                    let mut used = Rect::NOTHING;
                                    if let Some((v, done)) = control(
                                        ui,
                                        th,
                                        uid,
                                        cell,
                                        p,
                                        &face.short[m],
                                        cur,
                                        text,
                                        &mut used,
                                    ) {
                                        out.changed = Some((p.id, v));
                                        out.released |= done;
                                    }
                                    if cfg!(test) {
                                        out.cells.push((p.id, cell, used));
                                    }
                                }
                            }
                        }
                    }
                });
            if let Some(g) = toggle {
                let now = face.is_open(g as usize);
                face.open.insert(g, !now);
                face.open_ver += 1;
            }
        });
    if ui.input(|i| i.pointer.any_released()) {
        out.released = true;
    }
    out
}

/// How tall the panel's rows may be on a screen `screen_h` high: room
/// for the window's header above them, but always the first section
/// (its heading and every row of it) when the screen holds it.
fn view_height(face: &Face, screen_h: f32) -> f32 {
    let total = face.tops.last().copied().unwrap_or(0.0);
    let n = face.rows.len();
    let first = (1..n)
        .find(|&r| matches!(face.rows[r], Row::Head { .. }))
        .map_or(total, |r| face.tops[r] - HEAD_GAP);
    let fits = (screen_h - 160.0).max(120.0);
    (screen_h - 300.0)
        .clamp(200.0, 620.0)
        .max(first.min(fits))
        .min(fits)
}

/// A section's heading bar; true when clicked (to open or close it).
#[allow(clippy::too_many_arguments)]
fn section_head(
    ui: &mut egui::Ui,
    th: &Theme,
    id: egui::Id,
    at: egui::Pos2,
    w: f32,
    name: &str,
    n: u32,
    open: bool,
) -> bool {
    let rect = Rect::from_min_size(at, vec2(w, HEAD_H));
    let resp = ui.interact(rect, id, Sense::click());
    let p = ui.painter();
    let round = if th.bevel.is_some() { 0.0 } else { 3.0 };
    let fill = if resp.hovered() {
        lerp(th.panel_raised, th.text, 0.10)
    } else {
        lerp(th.panel_raised, th.background, 0.6)
    };
    p.rect_filled(rect, round, fill);
    p.line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0_f32, ca(th.accent, 90)),
    );
    let text = readable(c(th.text), fill, th);
    let dim = readable(c(th.text_dim), fill, th);
    // The arrow: right when closed, down when open.
    let ctr = pos2(rect.left() + 11.0, rect.center().y);
    let pts = if open {
        vec![
            ctr + vec2(-4.0, -2.0),
            ctr + vec2(4.0, -2.0),
            ctr + vec2(0.0, 3.0),
        ]
    } else {
        vec![
            ctr + vec2(-2.0, -4.0),
            ctr + vec2(3.0, 0.0),
            ctr + vec2(-2.0, 4.0),
        ]
    };
    p.add(egui::Shape::convex_polygon(pts, dim, Stroke::NONE));
    let mut job = egui::text::LayoutJob::default();
    job.append(
        name,
        0.0,
        egui::TextFormat {
            font_id: FontId::proportional(10.5),
            color: text,
            extra_letter_spacing: 1.2,
            ..Default::default()
        },
    );
    let g = p.layout_job(job);
    p.galley(
        pos2(rect.left() + 22.0, rect.center().y - g.size().y / 2.0),
        g,
        text,
    );
    p.text(
        pos2(rect.right() - 8.0, rect.center().y),
        Align2::RIGHT_CENTER,
        n.to_string(),
        FontId::monospace(10.0),
        dim,
    );
    resp.clicked()
}

/// One parameter's control in its cell. Some((new value, gesture done))
/// when it moved. `text`: the plug-in's wording of a value (0..1).
#[allow(clippy::too_many_arguments)]
fn control(
    ui: &mut egui::Ui,
    th: &Theme,
    uid: egui::Id,
    cell: Rect,
    p: &ParamInfo,
    name: &str,
    cur: f64,
    text: Option<&dyn Fn(f64) -> Option<String>>,
    used: &mut Rect,
) -> Option<(f64, bool)> {
    let id = uid.with(("ctl", p.id));
    // The content's width and height, to centre it in the cell.
    let font = FontId::proportional(11.5);
    let measure = |ui: &egui::Ui, s: &str| {
        ui.fonts(|f| {
            f.layout_no_wrap(s.to_string(), font.clone(), Color32::WHITE)
                .size()
                .x
        })
    };
    let mut k = kind(p);
    // Worded positions: buttons labelled with them when they fit, else a
    // stepped knob that reads them. A switch whose two positions are not
    // just off and on is two labelled buttons.
    let mut labels: Vec<String> = Vec::new();
    if let Some(t) = text {
        let steps = p.steps.max(1);
        if matches!(k, Kind::Segments(_) | Kind::Switch) {
            labels = (0..=steps)
                .map(|s| t(f64::from(s) / f64::from(steps)).unwrap_or_default())
                .collect();
            let plain = labels.iter().all(|l| l.is_empty())
                || (k == Kind::Switch && labels == ["Off", "On"]);
            if plain {
                labels.clear();
            } else {
                let w: f32 = labels.iter().map(|l| seg_w(ui, l)).sum();
                if w > cell.width() - 4.0 {
                    labels.clear();
                    k = Kind::Stepped(p.steps);
                } else if k == Kind::Switch {
                    k = Kind::Segments(2);
                }
            }
        }
    }
    // A switch's or a row's name is cut to its cell, so it never runs
    // under the next control (the whole name is in the tip).
    let room = (cell.width() - 6.0).max(20.0);
    let fitted;
    let name = match k {
        Kind::Switch => {
            fitted = fit_name(&crate::i18n::tr(name), room - 26.0, &|s| measure(ui, s));
            fitted.as_str()
        }
        Kind::Segments(_) => {
            fitted = fit_name(&crate::i18n::tr(name), room, &|s| measure(ui, s));
            fitted.as_str()
        }
        _ => name,
    };
    let size = match k {
        Kind::Knob | Kind::Stepped(_) => vec2(KNOB.max(66.0), KNOB + 2.0 + 13.0 + 2.0 + 18.0),
        Kind::Switch => vec2((measure(ui, name) + 26.0).min(room), 20.0),
        Kind::Segments(n) => {
            let buttons = if labels.is_empty() {
                f32::from(n) * SEG_W
            } else {
                labels.iter().map(|l| seg_w(ui, l)).sum()
            };
            vec2(buttons.max(measure(ui, name)).min(room), 13.0 + 4.0 + 22.0)
        }
    };
    let now = text.and_then(|t| t(cur));
    let off = ((cell.size() - size) / 2.0).max(egui::Vec2::ZERO);
    let rect = Rect::from_min_size(cell.min + off, size);
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(id)
            .max_rect(rect)
            .layout(Layout::top_down(Align::Center)),
    );
    let ui = &mut child;
    let default = p.default.clamp(0.0, 1.0);
    let (r, v) = match k {
        Kind::Knob => {
            let mut v = cur * 100.0;
            let r = widgets::knob(
                ui,
                id,
                &mut v,
                0.0,
                100.0,
                default * 100.0,
                false,
                KNOB,
                name,
                &[],
                &|x| {
                    text.and_then(|t| t(x / 100.0))
                        .unwrap_or_else(|| format!("{x:.1}%"))
                },
            );
            (r, v / 100.0)
        }
        Kind::Stepped(steps) => {
            let n = f64::from(steps);
            let pos = (cur * n).round();
            // While dragging, the knob's own (between-steps) position.
            let raw_id = id.with("raw");
            let raw: Option<f64> = ui.ctx().data(|d| d.get_temp(raw_id));
            let mut v = raw.unwrap_or(pos + 1.0);
            let before = v;
            let r = widgets::knob(
                ui,
                id,
                &mut v,
                1.0,
                n + 1.0,
                (default * n).round() + 1.0,
                false,
                KNOB,
                name,
                &[],
                &|x| {
                    text.and_then(|t| t(((x.round() - 1.0) / n).clamp(0.0, 1.0)))
                        .unwrap_or_else(|| format!("{} / {}", x.round(), steps + 1))
                },
            );
            if r.dragged() {
                ui.ctx().data_mut(|d| d.insert_temp(raw_id, v));
            } else if raw.is_some() {
                ui.ctx().data_mut(|d| d.remove::<f64>(raw_id));
            }
            let mut to = (v - 1.0).round().clamp(0.0, n);
            if r.changed() && to == pos && !r.dragged() && v != before {
                // A wheel notch is less than a step: one step its way.
                to = (pos + (v - before).signum()).clamp(0.0, n);
            }
            (r, to / n)
        }
        Kind::Switch => {
            let mut on = cur >= 0.5;
            let r = widgets::switch(ui, &mut on, name);
            (r, if on { 1.0 } else { 0.0 })
        }
        Kind::Segments(n) => {
            let steps = f64::from(n - 1);
            let mut at = (cur * steps).round() as usize;
            ui.label(RichText::new(name).size(10.5).color(c(th.text)));
            ui.add_space(2.0);
            let r = segments(ui, th, &mut at, n, &labels);
            (r, at as f64 / steps)
        }
    };
    *used = ui.min_rect();
    let reset = r.secondary_clicked();
    let r = r.on_hover_ui(|ui| tip(ui, p, k, now.as_deref()));
    if reset {
        return (default != cur).then_some((default, true));
    }
    let moved = r.changed() && (v - cur).abs() > 1e-9;
    let done = r.drag_stopped() || (r.changed() && !r.dragged());
    moved.then_some((v.clamp(0.0, 1.0), done))
}

/// `name`, cut with an ellipsis to fit `room` points as `width` measures.
fn fit_name(name: &str, room: f32, width: &dyn Fn(&str) -> f32) -> String {
    if width(name) <= room {
        return name.to_string();
    }
    let chars: Vec<char> = name.chars().collect();
    for n in (1..chars.len()).rev() {
        let mut cut: String = chars[..n].iter().collect();
        cut.truncate(cut.trim_end().len());
        cut.push('…');
        if width(&cut) <= room {
            return cut;
        }
    }
    "…".to_string()
}

/// Position names for stepped buttons, and a button's width.
const SEG: [&str; 4] = ["1", "2", "3", "4"];
const SEG_W: f32 = 24.0;

/// A labelled button's width.
fn seg_w(ui: &egui::Ui, label: &str) -> f32 {
    let w = ui.fonts(|f| {
        f.layout_no_wrap(
            label.to_string(),
            FontId::proportional(11.5),
            Color32::WHITE,
        )
        .size()
        .x
    });
    (w + 10.0).max(SEG_W)
}

/// A row of `n` numbered buttons (or buttons with `labels`), one lit
/// (the built-in stepped switch's look, with the lit number kept
/// readable on every theme).
fn segments(
    ui: &mut egui::Ui,
    th: &Theme,
    at: &mut usize,
    n: u8,
    labels: &[String],
) -> egui::Response {
    let widths: Vec<f32> = (0..usize::from(n))
        .map(|k| labels.get(k).map_or(SEG_W, |l| seg_w(ui, l)))
        .collect();
    let total: f32 = widths.iter().sum();
    let (rect, mut resp) = ui.allocate_exact_size(vec2(total, 22.0), Sense::click());
    let base = lerp(th.panel_raised, th.background, 0.3);
    let lit_fill = lerp(rgb(base), th.accent, 55.0 / 255.0);
    let pale = lerp(th.accent, [255, 255, 255], 0.35);
    let lit_text = [pale, c(th.accent), c(th.text)]
        .into_iter()
        .find(|col| crate::mall_life::contrast(rgb(*col), rgb(lit_fill)) >= 3.0)
        .unwrap_or(c(th.text));
    let hover = resp.hover_pos();
    let mut picked = None;
    let p = ui.painter();
    let mut x = rect.min.x;
    for (k, w) in widths.iter().enumerate() {
        let label: &str = labels
            .get(k)
            .map_or(SEG.get(k).copied().unwrap_or(""), |l| l.as_str());
        let r = Rect::from_min_size(pos2(x, rect.min.y), vec2(*w, rect.height()));
        x += w;
        let on = *at == k;
        let over = hover.is_some_and(|h| r.contains(h));
        let fill = if on {
            lit_fill
        } else if over {
            lerp(th.panel_raised, th.text, 0.10)
        } else {
            base
        };
        p.rect_filled(r, 0.0, fill);
        if th.bevel.is_some() {
            crate::skin::bevel(p, r, th, on);
        } else {
            p.rect_stroke(
                r,
                0.0,
                Stroke::new(1.0_f32, if on { c(th.accent) } else { ca(th.border, 220) }),
            );
        }
        if on {
            p.line_segment(
                [
                    pos2(r.left() + 4.0, r.bottom() - 2.0),
                    pos2(r.right() - 4.0, r.bottom() - 2.0),
                ],
                Stroke::new(2.0_f32, c(th.accent)),
            );
        }
        let text = if on {
            lit_text
        } else {
            readable(c(th.text), fill, th)
        };
        p.text(
            r.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(11.5),
            text,
        );
        if over && resp.clicked() {
            picked = Some(k);
        }
    }
    if let Some(k) = picked.filter(|k| k != at) {
        *at = k;
        resp.mark_changed();
    }
    resp
}

/// A control's tip: its whole name, units (or its value as the plug-in
/// words it) and what the mouse does.
fn tip(ui: &mut egui::Ui, p: &ParamInfo, k: Kind, now: Option<&str>) {
    ui.label(RichText::new(&p.title).strong());
    if let Some(now) = now {
        ui.label(format!("{}: {now}", tr("Now")));
    } else if !p.units.is_empty() {
        ui.label(format!("{}: {}", tr("Units"), p.units));
    }
    match k {
        Kind::Knob if now.is_some() => {
            ui.label(tr(
                "Drag or turn the wheel (Shift or Ctrl: fine). Double-click the value to type one.",
            ));
        }
        Kind::Stepped(_) | Kind::Segments(_) if now.is_some() => {}
        Kind::Knob => {
            ui.label(tr("Shown as a share of the control's range."));
            ui.label(tr(
                "Drag or turn the wheel (Shift or Ctrl: fine). Double-click the value to type one.",
            ));
        }
        Kind::Stepped(_) | Kind::Segments(_) => {
            ui.label(tr(
                "Positions are numbered in order (the plug-in's own names are in its window).",
            ));
        }
        Kind::Switch => {}
    }
    ui.label(tr("Right-click: back to the default."));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    fn p(id: u32, title: &str, steps: i32) -> ParamInfo {
        ParamInfo {
            id,
            title: title.into(),
            units: String::new(),
            steps,
            default: 0.5,
            hidden: false,
            module: String::new(),
        }
    }

    /// A big plug-in's list: 3,000 controls in named families, some
    /// switches and stepped ones.
    fn big(n: u32) -> Vec<ParamInfo> {
        (0..n)
            .map(|i| {
                let fam = ["Osc", "Filter", "Env", "LFO", "FX"][(i % 5) as usize];
                let steps = match i % 7 {
                    3 => 1,
                    5 => 2,
                    6 => 8,
                    _ => 0,
                };
                p(i, &format!("{fam} {} Param {i}", i / 100 + 1), steps)
            })
            .collect()
    }

    #[test]
    fn names_make_sections_and_short_names() {
        let titles = [
            "Osc 1 Level",
            "Osc 1 Pitch",
            "Osc 1 Shape",
            "Osc 2 Level",
            "Osc 2 Pitch",
            "Osc 2 Shape",
            "Filter Cutoff",
            "Filter Resonance",
            "Filter Drive",
            "Volume",
            "Pan",
            "Env Attack",
            "Env Decay",
            "Env Release",
        ];
        let g = group(&titles);
        let names: Vec<&str> = g.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Osc", "Filter", "General", "Env"]);
        assert_eq!(g[0].members.len(), 6);
        assert_eq!(short_name("Osc 1 Level", g[0].words), "1 Level");
        assert_eq!(short_name("Filter_Cutoff", 1), "Cutoff");
        assert_eq!(short_name("Volume", 1), "Volume");
        assert_eq!(
            short_name("A very long parameter name", 0).chars().count(),
            NAME_CHARS
        );
        // Short lists stay one plain section.
        assert_eq!(group(&titles[..5]).len(), 1);
        assert_eq!(group(&titles[..5])[0].name, "");
        // A big section is split by its next word.
        let many: Vec<String> = (0..120)
            .map(|i| format!("Osc {} Thing {i}", i / 30 + 1))
            .collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let g = group(&refs);
        let names: Vec<&str> = g.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Osc 1", "Osc 2", "Osc 3", "Osc 4"]);
        assert_eq!(short_name(&many[0], g[0].words), "Thing 0");
    }

    #[test]
    fn kinds_follow_steps() {
        assert_eq!(kind(&p(0, "a", 0)), Kind::Knob);
        assert_eq!(kind(&p(0, "a", 1)), Kind::Switch);
        assert_eq!(kind(&p(0, "a", 3)), Kind::Segments(4));
        assert_eq!(kind(&p(0, "a", 9)), Kind::Stepped(9));
    }

    /// Drives the panel headless.
    struct Rig {
        ctx: egui::Context,
        th: Theme,
        key: String,
        params: Vec<ParamInfo>,
        vals: RefCell<HashMap<u32, f64>>,
        time: f64,
        events: Vec<egui::Event>,
        last: Out,
    }

    impl Rig {
        fn new(key: &str, params: Vec<ParamInfo>) -> Rig {
            let ctx = egui::Context::default();
            let th = Theme::zero_point();
            th.apply(&ctx);
            forget(key);
            Rig {
                ctx,
                th,
                key: key.into(),
                params,
                vals: RefCell::new(HashMap::new()),
                time: 10.0,
                events: Vec::new(),
                last: Out::default(),
            }
        }

        fn frame(&mut self) -> std::time::Duration {
            self.time += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 900.0))),
                time: Some(self.time),
                focused: true,
                events: std::mem::take(&mut self.events),
                ..Default::default()
            };
            let params = &self.params;
            let vals = &self.vals;
            let th = self.th.clone();
            let key = self.key.clone();
            let mut got = Out::default();
            let t = std::time::Instant::now();
            let _ = self.ctx.run(input, |ctx| {
                widgets::set_theme(ctx, &th);
                egui::CentralPanel::default().show(ctx, |ui| {
                    let fetch = || params.clone();
                    let value =
                        |p: &ParamInfo| vals.borrow().get(&p.id).copied().unwrap_or(p.default);
                    let src = Source {
                        key: &key,
                        sig: 1,
                        fetch: &fetch,
                        value: &value,
                    };
                    got = panel(ui, &th, &src);
                });
            });
            let took = t.elapsed();
            if let Some((id, v)) = got.changed {
                self.vals.borrow_mut().insert(id, v);
            }
            self.last = got;
            took
        }

        fn val(&self, id: u32) -> f64 {
            self.vals.borrow().get(&id).copied().unwrap_or(0.5)
        }

        fn press(&mut self, at: egui::Pos2, button: egui::PointerButton, down: bool) {
            self.events.push(egui::Event::PointerButton {
                pos: at,
                button,
                pressed: down,
                modifiers: Default::default(),
            });
        }

        fn click(&mut self, at: egui::Pos2, button: egui::PointerButton) {
            self.events.push(egui::Event::PointerMoved(at));
            self.frame();
            self.press(at, button, true);
            self.frame();
            self.press(at, button, false);
            self.frame();
        }

        fn set_filter(&self, s: &str) {
            FACES.with(|f| {
                if let Some(face) = f.borrow_mut().get_mut(&self.key) {
                    face.filter = s.into();
                }
            });
        }
    }

    /// Where the first cell's knob and value box are.
    fn knob_and_box(cell: Rect) -> (egui::Pos2, egui::Pos2) {
        let top = cell.top() + (CELL_H - (KNOB + 2.0 + 13.0 + 2.0 + 18.0)) / 2.0;
        let x = cell.center().x;
        (
            pos2(x, top + KNOB / 2.0),
            pos2(x, top + KNOB + 2.0 + 13.0 + 2.0 + 9.0),
        )
    }

    #[test]
    fn knobs_turn_type_and_reset() {
        let mut rig = Rig::new("test-face-knobs", big(3000));
        rig.frame();
        rig.frame();
        let (id, cell) = rig.last.first.expect("a cell is drawn");
        assert_eq!(rig.last.total, 3000);
        let (knob, vbox) = knob_and_box(cell);

        // A drag up turns it up, and letting go ends the gesture.
        rig.events.push(egui::Event::PointerMoved(knob));
        rig.frame();
        rig.press(knob, egui::PointerButton::Primary, true);
        rig.frame();
        for k in 1..=4 {
            rig.events
                .push(egui::Event::PointerMoved(knob - vec2(0.0, 10.0 * k as f32)));
            rig.frame();
        }
        assert!(rig.val(id) > 0.6, "the knob turned up: {}", rig.val(id));
        rig.press(knob - vec2(0.0, 40.0), egui::PointerButton::Primary, false);
        rig.frame();
        assert!(rig.last.released);

        // Right-click puts it back to its default.
        rig.click(knob, egui::PointerButton::Secondary);
        assert!((rig.val(id) - 0.5).abs() < 1e-9, "reset: {}", rig.val(id));

        // Double-click the value to type one.
        rig.events.push(egui::Event::PointerMoved(vbox));
        rig.frame();
        for _ in 0..2 {
            rig.press(vbox, egui::PointerButton::Primary, true);
            rig.frame();
            rig.press(vbox, egui::PointerButton::Primary, false);
            rig.frame();
        }
        rig.events.push(egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        });
        rig.frame();
        rig.events.push(egui::Event::Text("25".into()));
        rig.frame();
        rig.events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        });
        rig.frame();
        assert!(
            (rig.val(id) - 0.25).abs() < 1e-6,
            "typed 25%: {}",
            rig.val(id)
        );
    }

    #[test]
    fn switches_and_steps_keep_to_their_positions() {
        let mut params = vec![p(7, "Bypass Thing", 1), p(8, "Mode", 2), p(9, "Voices", 8)];
        params[0].default = 0.0;
        let mut rig = Rig::new("test-face-steps", params);
        rig.frame();
        rig.frame();
        let (id, cell) = rig.last.first.unwrap();
        assert_eq!(id, 7);
        rig.click(cell.center(), egui::PointerButton::Primary);
        assert_eq!(rig.val(7), 1.0);
        // The third of Mode's three buttons.
        let cell2 = cell.translate(vec2(cell.width(), 0.0));
        let seg = pos2(
            cell2.center().x + SEG_W,
            cell2.top() + (CELL_H - 39.0) / 2.0 + 39.0 - 11.0,
        );
        rig.click(seg, egui::PointerButton::Primary);
        assert_eq!(rig.val(8), 1.0);
        // The stepped knob (third cell) dragged a little moves whole steps.
        let cell3 = cell.translate(vec2(cell.width() * 2.0, 0.0));
        let (knob, _) = knob_and_box(cell3);
        rig.events.push(egui::Event::PointerMoved(knob));
        rig.frame();
        rig.press(knob, egui::PointerButton::Primary, true);
        rig.frame();
        for k in 1..=10 {
            rig.events
                .push(egui::Event::PointerMoved(knob - vec2(0.0, 6.0 * k as f32)));
            rig.frame();
        }
        rig.press(knob - vec2(0.0, 60.0), egui::PointerButton::Primary, false);
        rig.frame();
        let v = rig.val(9) * 8.0;
        assert!(
            v > 4.0 && (v - v.round()).abs() < 1e-9,
            "on a step above the middle: {v}"
        );
    }

    #[test]
    fn search_filters_and_sections_fold() {
        let mut rig = Rig::new("test-face-search", big(3000));
        rig.frame();
        assert_eq!(rig.last.matches, 3000);
        rig.set_filter("param 123");
        rig.frame();
        // "Param 123" and "Param 1230".."1239".
        assert_eq!(rig.last.matches, 11);
        rig.set_filter("filter");
        rig.frame();
        assert_eq!(rig.last.matches, 600);
        rig.set_filter("no such thing");
        rig.frame();
        assert_eq!(rig.last.matches, 0);
        rig.set_filter("");
        rig.frame();
        let headed = FACES.with(|f| f.borrow()[&rig.key].groups.len());
        assert!(headed > 5, "big lists get sections: {headed}");
    }

    #[test]
    fn three_thousand_controls_draw_as_fast_as_thirty() {
        let mut big_rig = Rig::new("test-face-speed-big", big(3000));
        let mut small_rig = Rig::new("test-face-speed-small", big(30));
        for _ in 0..5 {
            big_rig.frame();
            small_rig.frame();
        }
        // Open every section so the big one has the most rows.
        FACES.with(|f| {
            let mut f = f.borrow_mut();
            let face = f.get_mut(&big_rig.key).unwrap();
            for g in 0..face.groups.len() as u32 {
                face.open.insert(g, true);
            }
            face.open_ver += 1;
        });
        big_rig.frame();
        let mut t_big = std::time::Duration::ZERO;
        let mut t_small = std::time::Duration::ZERO;
        let n = 40;
        for _ in 0..n {
            t_big += big_rig.frame();
            t_small += small_rig.frame();
        }
        let (b, s) = (t_big / n, t_small / n);
        eprintln!("frame with 3,000 controls: {b:?}; with 30: {s:?}");
        assert!(b < std::time::Duration::from_millis(40), "too slow: {b:?}");
        assert!(
            b.as_secs_f64() < s.as_secs_f64() * 3.0 + 0.002,
            "3,000 controls cost far more than 30: {b:?} vs {s:?}"
        );
    }
}
