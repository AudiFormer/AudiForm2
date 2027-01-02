// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Files panel, after Audition's: one list of the open sessions (the
//! one in front first, then those set aside), every open audio file, and
//! the session's MIDI clips.
//!
//! * The row open in the editor (the session in the Multitrack, or the
//!   file in the Waveform editor) is the active row: filled in the
//!   selection colour with a bar at its left. Picked rows are washed more
//!   lightly. Nothing else is coloured, so it is always clear what is open.
//! * Click picks a row; Ctrl+click adds or removes one; Shift+click picks
//!   the run from the last one picked; dragging in blank space (below the
//!   rows, between them, or over a file's channel lines) draws a band that
//!   picks every row it touches (with Ctrl, adds to the picked rows).
//!   Double-click opens a file in the Waveform editor, brings a session to
//!   the front, or opens a MIDI clip in the Piano Roll.
//! * × on any row closes it; on a picked row, every picked row. Delete
//!   (after a click in the panel) does the same. Edited files and
//!   sessions ask to be saved first; a MIDI clip is taken out of the
//!   session (one undoable step).
//! * ▸ on an audio file lists its channels ("1: Left", "2: Right").
//! * Drag the picked files onto the Multitrack: one per track from the
//!   drop time, or with Alt one after another on one track.
//! * Columns: Name, then any of Status, Duration, Sample Rate, Channels,
//!   Bit Depth, Source Format, Media Type and File Path. Right-click the
//!   headings to choose them; drag a heading's left edge to size it. Until
//!   chosen, the panel's width picks them. Click a heading to sort the
//!   files, again to reverse, a third time for the order they were
//!   opened. The filter box narrows the list by name.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use egui::{pos2, vec2, Align2, FontId, Rect, RichText, Rounding, Sense, Stroke};

use crate::i18n::{mark, tr};
use crate::sessions::Layout;
use crate::state::{DocId, Mode, State};
use crate::theme::{c, ca};
use af2_core::time::format_time;
use af2_core::{ClipId, TrackId};

/// What a drag from the Files panel carries: the files, in list order.
#[derive(Debug, Clone)]
pub struct DragFiles(pub Vec<DocId>);

/// A set-aside session dragged from the Files panel (its index among the
/// parked sessions), to go in as a session clip.
#[derive(Clone, Copy)]
pub struct DragSession(pub usize);

/// MIDI clips of the session dragged from the Files panel, in list order:
/// copies of them go where they are let go.
#[derive(Debug, Clone)]
pub struct DragMidi(pub Vec<ClipId>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Col {
    Name,
    Status,
    Duration,
    Rate,
    Channels,
    Bits,
    Format,
    Media,
    Path,
}

impl Col {
    /// The columns besides Name, in Audition's order.
    pub const OPTIONAL: [Col; 8] = [
        Col::Status,
        Col::Duration,
        Col::Rate,
        Col::Channels,
        Col::Bits,
        Col::Format,
        Col::Media,
        Col::Path,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Col::Name => mark("Name"),
            Col::Status => mark("Status"),
            Col::Duration => mark("Duration"),
            Col::Rate => mark("Sample Rate"),
            Col::Channels => mark("Channels"),
            Col::Bits => mark("Bit Depth"),
            Col::Format => mark("Source Format"),
            Col::Media => mark("Media Type"),
            Col::Path => mark("File Path"),
        }
    }

    fn key(self) -> &'static str {
        match self {
            Col::Name => "name",
            Col::Status => "status",
            Col::Duration => "duration",
            Col::Rate => "rate",
            Col::Channels => "channels",
            Col::Bits => "bits",
            Col::Format => "format",
            Col::Media => "media",
            Col::Path => "path",
        }
    }

    fn from_key(k: &str) -> Option<Col> {
        Col::OPTIONAL.iter().copied().find(|c| c.key() == k)
    }

    fn default_width(self) -> f32 {
        match self {
            Col::Name => 160.0,
            Col::Status => 54.0,
            Col::Duration => 62.0,
            Col::Rate => 70.0,
            Col::Channels => 58.0,
            Col::Bits => 58.0,
            Col::Format => 70.0,
            Col::Media => 64.0,
            Col::Path => 240.0,
        }
    }
}

/// A row of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Item {
    /// A session, by its key (the one in front or one set aside).
    Session(u64),
    Doc(DocId),
    Midi(ClipId),
}

/// The rubber band being drawn: where it started (from the list's top
/// left, so it holds while the list scrolls) and what was picked before.
#[derive(Debug, Clone)]
struct Band {
    from: egui::Vec2,
    base: Vec<Item>,
}

#[derive(Debug, Default)]
pub struct FilesUi {
    /// Picked files, in the order they were picked.
    pub selected: Vec<DocId>,
    /// Picked sessions and MIDI clips.
    pub others: Vec<Item>,
    /// Where a Shift+click run starts.
    pub anchor: Option<Item>,
    /// The sort column and whether it is reversed; None: opening order.
    pub sort: Option<(Col, bool)>,
    pub filter: String,
    /// Files that could not be closed, for the window that says why.
    pub in_use: Vec<DocId>,
    /// Files whose channels are listed under them.
    pub expanded: HashSet<DocId>,
    band: Option<Band>,
    /// Ctrl+A after a click in the panel: pick everything listed (done
    /// where the list's order is known).
    pub select_all: bool,
    /// Bit depths read from the files' headers, once each.
    bits: HashMap<PathBuf, Option<String>>,
}

impl FilesUi {
    /// A file has closed.
    pub fn forget(&mut self, id: DocId) {
        self.selected.retain(|&d| d != id);
        self.expanded.remove(&id);
        if self.anchor == Some(Item::Doc(id)) {
            self.anchor = None;
        }
    }

    /// The picked files in the order the list shows them.
    pub fn picked_in(&self, order: &[DocId]) -> Vec<DocId> {
        order
            .iter()
            .copied()
            .filter(|d| self.selected.contains(d))
            .collect()
    }

    pub fn is_picked(&self, it: Item) -> bool {
        match it {
            Item::Doc(d) => self.selected.contains(&d),
            _ => self.others.contains(&it),
        }
    }

    /// Anything picked (files, sessions or MIDI clips)?
    pub fn any_picked(&self) -> bool {
        !self.selected.is_empty() || !self.others.is_empty()
    }

    /// Every picked row: files, then sessions and MIDI clips.
    pub fn picked_items(&self) -> Vec<Item> {
        self.selected
            .iter()
            .map(|&d| Item::Doc(d))
            .chain(self.others.iter().copied())
            .collect()
    }

    /// Picks exactly `items`.
    pub fn set_picked(&mut self, items: impl IntoIterator<Item = Item>) {
        self.selected.clear();
        self.others.clear();
        for it in items {
            self.add(it);
        }
    }

    fn add(&mut self, it: Item) {
        match it {
            Item::Doc(d) if !self.selected.contains(&d) => self.selected.push(d),
            Item::Doc(_) => {}
            _ if !self.others.contains(&it) => self.others.push(it),
            _ => {}
        }
    }

    fn remove(&mut self, it: Item) {
        match it {
            Item::Doc(d) => self.selected.retain(|&x| x != d),
            _ => self.others.retain(|&x| x != it),
        }
    }

    /// A click on `it`, with Ctrl (`toggle`) or Shift (`run`), `order`
    /// being every row as listed.
    pub fn click(&mut self, order: &[Item], it: Item, toggle: bool, run: bool) {
        if run {
            if let Some(a) = self.anchor {
                let run = range_select(order, a, it);
                self.set_picked(run);
                return;
            }
        }
        if toggle {
            if self.is_picked(it) {
                self.remove(it);
            } else {
                self.add(it);
            }
        } else {
            self.set_picked([it]);
        }
        self.anchor = Some(it);
    }
}

/// A heading click: ascending, then reversed, then back to opening order.
pub fn next_sort(cur: Option<(Col, bool)>, col: Col) -> Option<(Col, bool)> {
    match cur {
        Some((c, false)) if c == col => Some((col, true)),
        Some((c, true)) if c == col => None,
        _ => Some((col, false)),
    }
}

/// Every row from `a` to `b` (either way round) in `order`.
pub fn range_select<T: Copy + PartialEq>(order: &[T], a: T, b: T) -> Vec<T> {
    let (Some(i), Some(j)) = (
        order.iter().position(|&d| d == a),
        order.iter().position(|&d| d == b),
    ) else {
        return vec![b];
    };
    let (i, j) = (i.min(j), i.max(j));
    order[i..=j].to_vec()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    /// `parked`: its index among the sessions set aside (None: in front).
    Session {
        parked: Option<usize>,
    },
    Doc {
        session_clip: bool,
    },
    Midi {
        track: TrackId,
    },
}

struct Row {
    item: Item,
    kind: Kind,
    name: String,
    dirty: bool,
    status: String,
    dur: f64,
    rate: u32,
    ch: usize,
    mask: Option<u32>,
    bits: String,
    format: String,
    media: String,
    path: String,
}

impl Row {
    fn cell(&self, col: Col) -> String {
        match col {
            Col::Name => self.name.clone(),
            Col::Status => self.status.clone(),
            Col::Duration => format_time(self.dur),
            Col::Rate if self.rate > 0 => format!("{} Hz", self.rate),
            Col::Channels => channels_label(self.ch),
            Col::Bits => self.bits.clone(),
            Col::Format => self.format.clone(),
            Col::Media => self.media.clone(),
            Col::Path => self.path.clone(),
            Col::Rate => String::new(),
        }
    }
}

fn channels_label(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => "Mono".into(),
        2 => "Stereo".into(),
        6 => "5.1".into(),
        8 => "7.1".into(),
        n => format!("{n} ch"),
    }
}

const ROW_H: f32 = 20.0;
/// Space between rows (where a rubber band can start).
const GAP: f32 = 2.0;
/// How much of a row's top and bottom starts a rubber band, not the row.
const BAND_EDGE: f32 = 4.0;
/// The narrowest the Name column gets.
const NAME_MIN: f32 = 96.0;
/// Room at the left of a name for the ▸ expander.
const INDENT: f32 = 14.0;

/// The narrowest an optional column gets, and the widest any does.
const COL_MIN: f32 = 30.0;
const COL_MAX: f32 = 900.0;

/// The columns shown until others are chosen.
const DEFAULT_COLS: [Col; 6] = [
    Col::Status,
    Col::Duration,
    Col::Rate,
    Col::Channels,
    Col::Bits,
    Col::Format,
];

/// The columns as laid out: the Name column's width and the optional
/// columns shown with theirs. Whatever the panel's width, every chosen
/// column stays; a narrow panel clips them and scrolls sideways.
#[derive(Debug, Clone, PartialEq)]
struct Columns {
    name: f32,
    cols: Vec<(Col, f32)>,
}

impl Columns {
    /// From the saved preference: none saved means the usual columns at
    /// their usual widths; otherwise the Name width (`name`) and the
    /// optional columns, in their saved order.
    fn from_prefs(saved: &[(String, f32)]) -> Columns {
        if saved.is_empty() {
            return Columns {
                name: Col::Name.default_width(),
                cols: DEFAULT_COLS
                    .iter()
                    .map(|c| (*c, c.default_width()))
                    .collect(),
            };
        }
        let name = saved
            .iter()
            .find(|(k, _)| k == Col::Name.key())
            .map_or(Col::Name.default_width(), |(_, w)| {
                w.clamp(NAME_MIN, COL_MAX)
            });
        let cols = saved
            .iter()
            .filter_map(|(k, w)| Col::from_key(k).map(|c| (c, w.clamp(COL_MIN, COL_MAX))))
            .collect();
        Columns { name, cols }
    }

    /// For the preference (the Name width first).
    fn to_prefs(&self) -> Vec<(String, f32)> {
        std::iter::once((Col::Name.key().to_string(), self.name))
            .chain(self.cols.iter().map(|(c, w)| (c.key().to_string(), *w)))
            .collect()
    }

    /// Each column's span from the list's left edge, Name first.
    fn spans(&self) -> Vec<(Col, f32, f32)> {
        let mut v = vec![(Col::Name, 0.0, self.name)];
        let mut x = self.name;
        for &(col, w) in &self.cols {
            v.push((col, x, x + w));
            x += w;
        }
        v
    }

    /// Every column's width together.
    fn total(&self) -> f32 {
        self.name + self.cols.iter().map(|c| c.1).sum::<f32>()
    }

    /// The width of the list's content in a panel `panel` wide: all the
    /// columns, or the panel where that is wider.
    fn content_width(&self, panel: f32) -> f32 {
        self.total().max(panel)
    }

    /// Span `i` (0: Name) made `dx` wider by dragging the divider at its
    /// right edge; the columns right of it move along.
    fn resize(&mut self, i: usize, dx: f32) {
        if i == 0 {
            self.name = (self.name + dx).clamp(NAME_MIN, COL_MAX);
        } else if let Some(c) = self.cols.get_mut(i - 1) {
            c.1 = (c.1 + dx).clamp(COL_MIN, COL_MAX);
        }
    }
}

/// The bit depth in a WAV, FLAC or AIFF header ("24", "32 (float)"), or
/// None for other formats.
fn probe_bits(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut b = vec![0u8; 64 * 1024];
    let n = std::fs::File::open(path).ok()?.read(&mut b).ok()?;
    let b = &b[..n];
    let u16le = |i: usize| b.get(i..i + 2).map(|x| u16::from_le_bytes([x[0], x[1]]));
    let u32le = |i: usize| {
        b.get(i..i + 4)
            .map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
    };
    let u32be = |i: usize| {
        b.get(i..i + 4)
            .map(|x| u32::from_be_bytes([x[0], x[1], x[2], x[3]]))
    };
    if b.len() >= 12 && (b.starts_with(b"RIFF") || b.starts_with(b"RF64") || b.starts_with(b"BW64"))
    {
        let mut at = 12;
        while at + 8 <= b.len() {
            let id = &b[at..at + 4];
            let len = u32le(at + 4)? as usize;
            if id == b"fmt " {
                let mut tag = u16le(at + 8)?;
                let bits = u16le(at + 22)?;
                if tag == 0xFFFE {
                    tag = u16le(at + 32).unwrap_or(1);
                }
                return Some(if tag == 3 {
                    format!("{bits} (float)")
                } else {
                    bits.to_string()
                });
            }
            at += 8 + len + (len & 1);
        }
        return None;
    }
    if b.starts_with(b"fLaC") && b.len() >= 8 + 14 {
        // STREAMINFO: 20 bits rate, 3 channels, 5 bits per sample - 1.
        let s = &b[8..];
        let bits = (((s[12] & 1) << 4) | (s[13] >> 4)) + 1;
        return Some(bits.to_string());
    }
    if b.starts_with(b"FORM") && b.len() >= 12 && (&b[8..12] == b"AIFF" || &b[8..12] == b"AIFC") {
        let mut at = 12;
        while at + 8 <= b.len() {
            let len = u32be(at + 4)? as usize;
            if &b[at..at + 4] == b"COMM" {
                let x = b.get(at + 14..at + 16)?;
                return Some(u16::from_be_bytes([x[0], x[1]]).to_string());
            }
            at += 8 + len + (len & 1);
        }
    }
    None
}

fn format_of(path: Option<&Path>) -> String {
    path.and_then(|p| p.extension())
        .map(|e| e.to_string_lossy().to_ascii_uppercase())
        .unwrap_or_default()
}

/// The row that is open in the editor: the session in the Multitrack, or
/// the file in the Waveform editor.
fn active_item(st: &State) -> Option<Item> {
    match st.mode {
        Mode::Multitrack => (!st.front_is_blank()).then_some(Item::Session(st.sessions.key)),
        Mode::Waveform => st.current.map(Item::Doc),
    }
}

/// Every row, in list order: sessions, files (filtered and sorted), MIDI.
fn build_rows(st: &mut State) -> Vec<Row> {
    let filter = st.files_ui.filter.to_lowercase();
    let keep = |name: &str| filter.is_empty() || name.to_lowercase().contains(&filter);
    let mut out = Vec::new();
    if !st.front_is_blank() {
        let p = st.session_path.as_deref();
        out.push(Row {
            item: Item::Session(st.sessions.key),
            kind: Kind::Session { parked: None },
            name: st.session.name.clone(),
            dirty: st.session_dirty,
            status: "Front".into(),
            dur: st.session.duration(),
            rate: st.session.rate,
            ch: 0,
            mask: None,
            bits: format!("{}", st.session.bit_depth),
            format: format_of(p),
            media: "Session".into(),
            path: p.map_or("Not saved yet".into(), |p| p.display().to_string()),
        });
    }
    for (i, s) in st.sessions.parked.iter().enumerate() {
        let p = s.path.as_deref();
        out.push(Row {
            item: Item::Session(s.key),
            kind: Kind::Session { parked: Some(i) },
            name: s.session.name.clone(),
            dirty: s.dirty,
            status: "Set aside".into(),
            dur: s.session.duration(),
            rate: s.session.rate,
            ch: 0,
            mask: None,
            bits: format!("{}", s.session.bit_depth),
            format: format_of(p),
            media: "Session".into(),
            path: p.map_or("Not saved yet".into(), |p| p.display().to_string()),
        });
    }
    out.retain(|r| keep(&r.name));
    let mut docs = Vec::new();
    for d in &st.docs {
        if !keep(&d.name) {
            continue;
        }
        let bits = match &d.path {
            Some(p) => st
                .files_ui
                .bits
                .entry(p.clone())
                .or_insert_with(|| probe_bits(p))
                .clone()
                .unwrap_or_default(),
            None => d
                .new_bits
                .map_or("32 (float)".to_string(), |b| b.to_string()),
        };
        docs.push(Row {
            item: Item::Doc(d.id),
            kind: Kind::Doc {
                session_clip: false,
            },
            name: d.name.clone(),
            dirty: d.dirty,
            status: String::new(),
            dur: d.duration(),
            rate: d.buf.rate,
            ch: d.buf.num_channels(),
            mask: d.channel_mask,
            bits,
            format: format_of(d.path.as_deref()),
            media: "Audio".into(),
            path: d
                .path
                .as_ref()
                .map_or("Not saved yet".into(), |p| p.display().to_string()),
        });
    }
    for r in &mut docs {
        let Item::Doc(id) = r.item else { continue };
        let used = st.doc_used(id);
        let session_clip = st
            .media_docs
            .iter()
            .any(|(m, d)| *d == id && st.session.linked.contains_key(m));
        r.kind = Kind::Doc { session_clip };
        r.status = if session_clip {
            "Session"
        } else if r.dirty {
            "Edited"
        } else if used {
            "In use"
        } else {
            "Ready"
        }
        .into();
        if session_clip {
            r.media = "Session mix".into();
        }
    }
    if let Some((col, rev)) = st.files_ui.sort {
        docs.sort_by(|a, b| {
            let o = match col {
                Col::Name => crate::sessions::natural_cmp(&a.name, &b.name),
                Col::Duration => a.dur.total_cmp(&b.dur),
                Col::Rate => a.rate.cmp(&b.rate),
                Col::Channels => a.ch.cmp(&b.ch),
                other => crate::sessions::natural_cmp(&a.cell(other), &b.cell(other)),
            };
            if rev {
                o.reverse()
            } else {
                o
            }
        });
    }
    out.extend(docs);
    let tempo = st.session.tempo.clone();
    for t in &st.session.tracks {
        for m in &t.midi {
            let name = format!("{} \u{2022} {}", t.name, m.name);
            if !keep(&name) {
                continue;
            }
            out.push(Row {
                item: Item::Midi(m.id),
                kind: Kind::Midi { track: t.id },
                name,
                dirty: false,
                status: format!("{} notes", m.notes.len()),
                dur: tempo.secs(m.start + m.length) - tempo.secs(m.start),
                rate: 0,
                ch: 0,
                mask: None,
                bits: String::new(),
                format: String::new(),
                media: "MIDI".into(),
                path: String::new(),
            });
        }
    }
    out
}

/// What a click in the list asked for, done once the list is drawn.
enum Action {
    OpenDoc(DocId),
    AtPlayhead,
    AsTracks,
    /// The AI Stems panel, for the picked files (this one in front when it
    /// is the only one).
    Stems(DocId),
    /// Sync Recordings on the two picked files.
    Sync,
    Close(Vec<Item>),
    RemoveUnused,
    SelectAll,
    Session(u64, SessionAct),
    OpenMidi(ClipId),
    ShowMidi(ClipId, TrackId),
}

#[derive(Clone, Copy)]
enum SessionAct {
    Switch,
    Save,
    CloseAll,
}

pub fn files(ui: &mut egui::Ui, st: &mut State) {
    let th = st.theme.clone();
    // A click here gives the panel the keys (Delete closes the picked
    // rows); a click anywhere else takes them back.
    // Only presses on this panel itself count: inside its own area and
    // on its own layer (not a window, menu or panel drawn over it).
    let panel = ui.max_rect().intersect(ui.clip_rect());
    let layer = ui.layer_id();
    let ctx = ui.ctx().clone();
    let ours = move |q: egui::Pos2| panel.contains(q) && ctx.layer_id_at(q).map_or(true, |l| l == layer);
    if let Some(q) = ui.input(|i| i.pointer.press_origin().filter(|_| i.pointer.any_pressed())) {
        st.files_focus = ours(q);
    }
    ui.horizontal_wrapped(|ui| {
        if ui
            .button(tr("New Audio File"))
            .on_hover_text(tr("New empty audio file, listed here"))
            .clicked()
        {
            crate::new_dialogs::open_new_file(st);
        }
        if ui
            .button(tr("New Session"))
            .on_hover_text(tr(
                "New Multitrack session (the one open is set aside, not closed)",
            ))
            .clicked()
        {
            crate::new_dialogs::open_new_session(st, None);
        }
        if ui
            .button(tr("Open"))
            .on_hover_text(tr("Open audio or a session (Ctrl+O)"))
            .clicked()
        {
            crate::ui::open_dialog(st);
        }
    });
    ui.add(
        egui::TextEdit::singleline(&mut st.files_ui.filter)
            .hint_text(tr("Filter by name"))
            .desired_width(f32::INFINITY),
    );
    ui.add_space(2.0);

    // Sessions and MIDI clips that went away are no longer picked.
    let keys: Vec<u64> = (!st.front_is_blank())
        .then_some(st.sessions.key)
        .into_iter()
        .chain(st.sessions.parked.iter().map(|p| p.key))
        .collect();
    {
        let session = &st.session;
        st.files_ui.others.retain(|it| match it {
            Item::Session(k) => keys.contains(k),
            Item::Midi(id) => session.find_midi(*id).is_some(),
            Item::Doc(_) => false,
        });
    }

    let rows = build_rows(st);
    let order: Vec<Item> = rows.iter().map(|r| r.item).collect();
    let doc_order: Vec<DocId> = rows
        .iter()
        .filter_map(|r| match r.item {
            Item::Doc(d) => Some(d),
            _ => None,
        })
        .collect();
    let active = active_item(st);

    // Column spans at their own widths; past the panel's width the
    // columns are clipped and the list scrolls sideways.
    let w = ui.available_width();
    let layout = Columns::from_prefs(&st.prefs.files_columns);
    let cols = layout.cols.clone();
    let cw = layout.content_width(w);
    let spans = layout.spans();

    let mut act: Option<Action> = None;
    let mut new_cols: Option<Columns> = None;
    let mut save_cols = false;
    let mut reset_cols = false;
    let m = ui.input(|i| i.modifiers);
    egui::ScrollArea::horizontal()
        .id_salt("af2-files-h")
        .drag_to_scroll(false)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let view_h = ui.available_height();
            ui.allocate_ui(vec2(cw, view_h), |ui| {
                ui.set_min_width(cw);
                // Headings.
                let (head, hresp) = ui.allocate_exact_size(vec2(cw, ROW_H), Sense::click());
                let p = ui.painter_at(head);
                p.line_segment(
                    [head.left_bottom(), head.right_bottom()],
                    Stroke::new(1.0_f32, c(th.border)),
                );
                for &(col, x0, x1) in &spans {
                    let mark = match st.files_ui.sort {
                        Some((c, false)) if c == col => " ▲",
                        Some((c, true)) if c == col => " ▼",
                        _ => "",
                    };
                    ui.painter_at(Rect::from_min_max(
                        pos2(head.left() + x0, head.top()),
                        pos2(head.left() + x1 - 2.0, head.bottom()),
                    ))
                    .text(
                        pos2(head.left() + x0 + if col == Col::Name { INDENT } else { 4.0 }, head.center().y),
                        Align2::LEFT_CENTER,
                        format!("{}{mark}", tr(col.label())),
                        FontId::proportional(11.0),
                        c(th.text_dim),
                    );
                    if x0 > 0.0 {
                        p.line_segment(
                            [pos2(head.left() + x0, head.top() + 4.0), pos2(head.left() + x0, head.bottom() - 4.0)],
                            Stroke::new(1.0_f32, ca(th.border, 160)),
                        );
                    }
                    if hresp.clicked() {
                        if let Some(pp) = hresp.interact_pointer_pos() {
                            let x = pp.x - head.left();
                            if x >= x0 && x < x1 {
                                st.files_ui.sort = next_sort(st.files_ui.sort, col);
                            }
                        }
                    }
                }
                let hresp = hresp.on_hover_text(tr(
                    "Click to sort the files; right-click to choose the columns; drag a heading's edge to size it",
                ));
                // Drag the divider at a column's right edge to size that
                // column (the ones right of it move along).
                for (i, &(col, _, x1)) in spans.iter().enumerate() {
                    let grip = Rect::from_center_size(pos2(head.left() + x1, head.center().y), vec2(7.0, ROW_H));
                    let g = ui.interact(grip, ui.id().with(("af2-files-col-grip", col.key())), Sense::drag());
                    if g.hovered() || g.dragged() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                    }
                    if g.dragged() {
                        let mut v = new_cols.take().unwrap_or_else(|| layout.clone());
                        v.resize(i, g.drag_delta().x);
                        new_cols = Some(v);
                    }
                    if g.drag_stopped() {
                        save_cols = true;
                        new_cols.get_or_insert_with(|| layout.clone());
                    }
                }
                hresp.context_menu(|ui| {
                    ui.label(RichText::new(tr("Columns")).strong());
                    let mut v = cols.clone();
                    let mut changed = false;
                    for col in Col::OPTIONAL {
                        let mut on = v.iter().any(|c| c.0 == col);
                        if ui.checkbox(&mut on, tr(col.label())).changed() {
                            changed = true;
                            if on {
                                // In Audition's order.
                                let at = v
                                    .iter()
                                    .position(|c| {
                                        Col::OPTIONAL.iter().position(|x| *x == c.0)
                                            > Col::OPTIONAL.iter().position(|x| *x == col)
                                    })
                                    .unwrap_or(v.len());
                                v.insert(at, (col, col.default_width()));
                            } else {
                                v.retain(|c| c.0 != col);
                            }
                        }
                    }
                    if changed {
                        new_cols = Some(Columns {
                            name: layout.name,
                            cols: v,
                        });
                        save_cols = true;
                    }
                    ui.separator();
                    if ui
                        .button(tr("Default Columns"))
                        .on_hover_text(tr("The usual columns at their usual widths"))
                        .clicked()
                    {
                        reset_cols = true;
                        save_cols = true;
                        ui.close_menu();
                    }
                });

                // The list.
                let list_h = (view_h - ROW_H).max(ROW_H);
                egui::ScrollArea::vertical()
                    .id_salt("af2-files-list")
                    .drag_to_scroll(false)
                    .auto_shrink([false, false])
                    .max_height(list_h)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = GAP;
                        let origin = ui.cursor().min;
                        // Blank space and the gaps between rows: a press
                        // there starts a rubber band (the rows lie on top).
                        let chan_rows: usize = rows
                            .iter()
                            .filter_map(|r| match r.item {
                                Item::Doc(d) if st.files_ui.expanded.contains(&d) => Some(r.ch),
                                _ => None,
                            })
                            .sum();
                        let total = (rows.len() + chan_rows) as f32 * (ROW_H + GAP) + 8.0;
                        let bg_rect = Rect::from_min_size(origin, vec2(cw, total.max(list_h)));
                        let bg = ui.interact(bg_rect, ui.id().with("af2-files-band"), Sense::click_and_drag());
                        let band_from = |ui: &egui::Ui, st: &mut State, r: &egui::Response| {
                            if r.drag_started() {
                                let start = ui.input(|i| i.pointer.press_origin());
                                if let Some(p) = start.or(r.interact_pointer_pos()) {
                                    let base = if m.command || m.shift {
                                        st.files_ui.picked_items()
                                    } else {
                                        Vec::new()
                                    };
                                    st.files_ui.band = Some(Band { from: p - origin, base });
                                }
                            }
                            if r.clicked() && !m.command && !m.shift {
                                st.files_ui.set_picked([]);
                            }
                        };
                        band_from(ui, st, &bg);
                        let mut rects: Vec<(Item, Rect)> = Vec::with_capacity(rows.len());
                        for row in &rows {
                            let rect = draw_row(ui, st, row, &spans, cw, active, &order, &doc_order, m, &mut act);
                            rects.push((row.item, rect));
                        }
                        // A drag that starts in the top or bottom few
                        // pixels of a row draws a rubber band instead of
                        // carrying the row, so one is easy to begin between
                        // rows. Clicks there still pick the row. Only
                        // presses in the list as shown count: the rows run
                        // on past the panel's edge, under other panels
                        // (a knob dragged beside the list is not a band).
                        if st.files_ui.band.is_none() && ui.ctx().dragged_id().is_some() {
                            let shown = ui.clip_rect();
                            let at = ui
                                .input(|i| i.pointer.press_origin())
                                .filter(|p| shown.contains(*p) && ours(*p));
                            let on_edge = at.is_some_and(|p| {
                                rects.iter().any(|(_, rr)| {
                                    rr.contains(p)
                                        && (p.y < rr.top() + BAND_EDGE || p.y > rr.bottom() - BAND_EDGE)
                                })
                            });
                            if let (true, Some(p)) = (on_edge, at) {
                                ui.ctx().stop_dragging();
                                egui::DragAndDrop::clear_payload(ui.ctx());
                                let base = if m.command || m.shift {
                                    st.files_ui.picked_items()
                                } else {
                                    Vec::new()
                                };
                                st.files_ui.band = Some(Band { from: p - origin, base });
                            }
                        }
                        // The rubber band.
                        if let Some(band) = st.files_ui.band.clone() {
                            let down = ui.input(|i| i.pointer.primary_down());
                            let cur = ui.input(|i| i.pointer.interact_pos()).unwrap_or(origin + band.from);
                            let r = Rect::from_two_pos(origin + band.from, cur);
                            let mut items = band.base.clone();
                            for (it, rr) in &rects {
                                if rr.intersects(r) && !items.contains(it) {
                                    items.push(*it);
                                }
                            }
                            if r.width() + r.height() > 3.0 {
                                st.files_ui.set_picked(items.iter().copied());
                                if let Some(&last) = items.last() {
                                    st.files_ui.anchor = Some(last);
                                }
                            }
                            ui.painter().rect(
                                r,
                                Rounding::same(2.0),
                                ca(th.selection, 40),
                                Stroke::new(1.0_f32, ca(th.selection, 200)),
                            );
                            if !down || bg.drag_stopped() {
                                st.files_ui.band = None;
                            }
                            // Near the list's edges it scrolls.
                            let clip = ui.clip_rect();
                            if cur.y > clip.bottom() - 6.0 {
                                ui.scroll_with_delta(vec2(0.0, -8.0));
                            } else if cur.y < clip.top() + 6.0 {
                                ui.scroll_with_delta(vec2(0.0, 8.0));
                            }
                        }
                        for name in st.loading() {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new(format!("{name} (reading)")).color(c(th.text_dim)));
                            });
                        }
                        // The hint only while there is nothing to list.
                        if rows.is_empty() && st.jobs.is_empty() && st.files_ui.filter.is_empty() {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(tr("Drop audio files or folders anywhere in the window."))
                                    .color(c(th.text_dim)),
                            );
                        }
                        // Fill the view, so there is blank space to press in.
                        let used = ui.cursor().min.y - origin.y;
                        if used < list_h - 2.0 {
                            ui.allocate_space(vec2(cw, list_h - 2.0 - used));
                        }
                    });
            });
        });

    if reset_cols {
        st.prefs.files_columns = Vec::new();
    } else if let Some(v) = new_cols {
        st.prefs.files_columns = v.to_prefs();
    }
    if save_cols {
        st.prefs.save();
    }
    if std::mem::take(&mut st.files_ui.select_all) {
        act = Some(Action::SelectAll);
    }
    match act {
        Some(Action::OpenDoc(id)) => {
            st.current = Some(id);
            st.mode = Mode::Waveform;
        }
        Some(Action::AtPlayhead) => {
            let track = st
                .selected_track
                .or(st.session.tracks.first().map(|t| t.id));
            let at = st.session_cursor;
            let picked = st.files_ui.picked_in(&doc_order);
            st.import_docs(
                picked,
                Layout::Drop {
                    track,
                    at,
                    alt: true,
                },
            );
        }
        Some(Action::AsTracks) => {
            let picked = st.files_ui.picked_in(&doc_order);
            st.import_docs(picked, Layout::AsTracks);
        }
        Some(Action::Stems(id)) => {
            if st.files_ui.selected.len() < 2 {
                st.current = Some(id);
                st.mode = Mode::Waveform;
            }
            st.want_stems = true;
        }
        Some(Action::Sync) => crate::sync_recordings::open_files(st),
        Some(Action::Close(items)) => {
            close_items(st, items);
        }
        Some(Action::RemoveUnused) => st.remove_unused_files(),
        Some(Action::SelectAll) => st.files_ui.set_picked(order.iter().copied()),
        Some(Action::Session(key, a)) => session_act(st, key, a),
        Some(Action::OpenMidi(id)) => {
            st.mode = Mode::Multitrack;
            st.piano_clip = Some(id);
            st.want_piano = true;
        }
        Some(Action::ShowMidi(id, track)) => {
            st.mode = Mode::Multitrack;
            st.selected_track = Some(track);
            if let Some((ti, ci)) = st.session.find_midi(id) {
                let t = st.session.tempo.secs(st.session.tracks[ti].midi[ci].start);
                st.jump_to(t);
            }
        }
        None => {}
    }
}

/// One row (and, for an expanded file, its channel lines). Returns the
/// row's rectangle.
#[allow(clippy::too_many_arguments)]
fn draw_row(
    ui: &mut egui::Ui,
    st: &mut State,
    row: &Row,
    spans: &[(Col, f32, f32)],
    cw: f32,
    active: Option<Item>,
    order: &[Item],
    doc_order: &[DocId],
    m: egui::Modifiers,
    act: &mut Option<Action>,
) -> Rect {
    let th = st.theme.clone();
    let picked = st.files_ui.is_picked(row.item);
    let on = active == Some(row.item);
    let name_w = spans[0].2;
    // The row's wash, and words that read on it: the theme's own colours
    // where they do, else its background (dark words on a bright wash).
    let wash = if on {
        Some(ca(th.selection, 120))
    } else if picked {
        Some(ca(th.selection, th.selection_alpha.max(55)))
    } else {
        None
    };
    let (name_col, dim_col) = match wash {
        Some(w) => {
            use crate::theme::{over, readable, READ_TEXT};
            let g = [over(th.panel, w)];
            (
                c(readable(&g, &[th.text, th.background, th.panel], READ_TEXT)),
                c(readable(
                    &g,
                    &[th.text_dim, th.text, th.background],
                    READ_TEXT,
                )),
            )
        }
        None => (c(th.text), c(th.text_dim)),
    };
    let paint = |ui: &mut egui::Ui, rect: Rect| {
        let p = ui.painter_at(rect);
        if let Some(w) = wash {
            p.rect_filled(rect, Rounding::same(3.0), w);
        }
        if on {
            p.rect_filled(
                Rect::from_min_size(rect.min, vec2(3.0, rect.height())),
                Rounding::same(1.5),
                c(th.selection),
            );
        }
        for &(col, x0, x1) in spans {
            let mut clip = Rect::from_min_max(
                pos2(rect.left() + x0 + 4.0, rect.top()),
                pos2(rect.left() + x1 - 2.0, rect.bottom()),
            );
            if col == Col::Name {
                // Room for the expander and, at the right, the ×.
                clip.min.x = rect.left() + INDENT;
                clip.max.x = rect.left() + name_w - 18.0;
            }
            let (text, color, size) = match (col, row.kind) {
                (Col::Name, Kind::Session { parked }) => (
                    format!(
                        "{} {}{}",
                        if parked.is_none() { "▶" } else { "▷" },
                        row.name,
                        if row.dirty { " *" } else { "" }
                    ),
                    name_col,
                    12.5,
                ),
                (Col::Name, Kind::Midi { .. }) => {
                    (format!("\u{266a} MIDI {}", row.name), name_col, 12.0)
                }
                (Col::Name, Kind::Doc { session_clip }) => {
                    if session_clip {
                        // The stack of tracks a session clip shows.
                        let y = clip.center().y;
                        for (k, w) in [11.0_f32, 8.5, 6.0].iter().enumerate() {
                            p.rect_filled(
                                Rect::from_min_size(
                                    pos2(clip.left(), y - 5.0 + k as f32 * 3.8),
                                    vec2(*w, 2.4),
                                ),
                                Rounding::same(1.0),
                                dim_col,
                            );
                        }
                        clip.min.x += 15.0;
                    }
                    (
                        format!("{}{}", row.name, if row.dirty { " *" } else { "" }),
                        name_col,
                        12.5,
                    )
                }
                (col, _) => (row.cell(col), dim_col, 11.0),
            };
            if text.is_empty() || clip.width() <= 0.0 {
                continue;
            }
            ui.painter_at(clip).text(
                pos2(clip.left(), clip.center().y),
                Align2::LEFT_CENTER,
                text,
                FontId::proportional(size),
                color,
            );
        }
    };
    let (rect, resp) = match row.kind {
        Kind::Doc { .. } => {
            let Item::Doc(id) = row.item else {
                unreachable!()
            };
            let payload = if picked {
                st.files_ui.picked_in(doc_order)
            } else {
                vec![id]
            };
            let ir =
                ui.dnd_drag_source(egui::Id::new(("af2-file", id)), DragFiles(payload), |ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(cw, ROW_H), Sense::hover());
                    paint(ui, rect);
                    rect
                });
            (ir.inner, ir.response.interact(Sense::click()))
        }
        Kind::Session { parked } => {
            let (rect, r) = ui.allocate_exact_size(vec2(cw, ROW_H), Sense::click_and_drag());
            paint(ui, rect);
            // A set-aside session drags onto the tracks as a session clip.
            if let Some(i) = parked {
                if r.drag_started() {
                    egui::DragAndDrop::set_payload(ui.ctx(), DragSession(i));
                }
                if r.dragged() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                }
            }
            (rect, r)
        }
        Kind::Midi { .. } => {
            let Item::Midi(id) = row.item else {
                unreachable!()
            };
            // The picked MIDI clips when this is one of them, in list order.
            let payload: Vec<ClipId> = if picked {
                order
                    .iter()
                    .filter_map(|it| match it {
                        Item::Midi(m) if st.files_ui.is_picked(*it) => Some(*m),
                        _ => None,
                    })
                    .collect()
            } else {
                vec![id]
            };
            let ir = ui.dnd_drag_source(
                egui::Id::new(("af2-file-midi", id)),
                DragMidi(payload),
                |ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(cw, ROW_H), Sense::hover());
                    paint(ui, rect);
                    rect
                },
            );
            (ir.inner, ir.response.interact(Sense::click()))
        }
    };

    // The expander, on audio files.
    let mut toggle_open = false;
    if let (Kind::Doc { .. }, Item::Doc(id)) = (row.kind, row.item) {
        let open = st.files_ui.expanded.contains(&id);
        let er =
            Rect::from_center_size(pos2(rect.left() + 7.0, rect.center().y), vec2(14.0, ROW_H));
        let e = ui.interact(er, ui.id().with(("af2-files-expand", id)), Sense::click());
        ui.painter().text(
            er.center(),
            Align2::CENTER_CENTER,
            if open { "▾" } else { "▸" },
            FontId::proportional(11.0),
            if e.hovered() { name_col } else { dim_col },
        );
        if e.on_hover_text(if open {
            "Hide the channels"
        } else {
            "Show the channels"
        })
        .clicked()
        {
            toggle_open = true;
        }
    }

    // ×: closes this row, or every picked row when it is one of them.
    let xr = Rect::from_center_size(
        pos2(rect.left() + name_w - 10.0, rect.center().y),
        vec2(16.0, 16.0),
    );
    let x = ui.interact(
        xr,
        ui.id().with(("af2-files-close", row.item)),
        Sense::click(),
    );
    ui.painter().text(
        xr.center(),
        Align2::CENTER_CENTER,
        "×",
        FontId::proportional(14.0),
        if x.hovered() {
            c(th.accent_alt)
        } else {
            ca(crate::theme::rgb(dim_col), 200)
        },
    );
    let n = st.files_ui.picked_items().len();
    let close_tip = if picked && n > 1 {
        format!("Close the {n} picked rows")
    } else {
        match row.kind {
            Kind::Session { .. } => "Close this session".to_string(),
            Kind::Doc { .. } => "Close this file".to_string(),
            Kind::Midi { .. } => {
                "Remove this MIDI clip from the session (Undo brings it back)".to_string()
            }
        }
    };
    if x.on_hover_text(close_tip).clicked() {
        let items = if picked {
            st.files_ui.picked_items()
        } else {
            vec![row.item]
        };
        *act = Some(Action::Close(items));
    }

    // Hover, clicks and the menu.
    let resp = match row.kind {
        Kind::Doc { .. } => resp.on_hover_text(format!(
            "{}\n{} • {} Hz • {} ch{}\nDouble-click to edit; drag onto the Multitrack (Alt: one after another)",
            row.path,
            format_time(row.dur),
            row.rate,
            row.ch,
            if row.status == "In use" { " • in a session" } else { "" }
        )),
        Kind::Session { parked: None } => resp.on_hover_text(tr("The session in the Multitrack. Double-click to show it.")),
        Kind::Session { .. } => resp.on_hover_text(
            tr("Set aside with its unsaved changes. Double-click to bring it to the front, or drag it onto a track to put its mix in as a session clip."),
        ),
        Kind::Midi { .. } => resp.on_hover_text(tr("Double-click to open it in the Piano Roll")),
    };
    if resp.clicked() {
        st.files_ui.click(order, row.item, m.command, m.shift);
    }
    if resp.secondary_clicked() && !picked {
        st.files_ui.click(order, row.item, false, false);
    }
    if resp.double_clicked() {
        *act = Some(match (row.kind, row.item) {
            (Kind::Doc { .. }, Item::Doc(id)) => Action::OpenDoc(id),
            (Kind::Session { .. }, Item::Session(k)) => Action::Session(k, SessionAct::Switch),
            (_, Item::Midi(id)) => Action::OpenMidi(id),
            _ => return rect,
        });
    }
    resp.context_menu(|ui| match (row.kind, row.item) {
        (Kind::Doc { .. }, Item::Doc(id)) => {
            let n = st.files_ui.selected.len().max(1);
            let files = if n == 1 { "File".to_string() } else { format!("{n} Files") };
            if ui.button(tr("Edit in Waveform Editor")).clicked() {
                *act = Some(Action::OpenDoc(id));
                ui.close_menu();
            }
            if ui
                .button(format!("Insert {files} at Playhead"))
                .on_hover_text(tr("On the selected track, one after another"))
                .clicked()
            {
                *act = Some(Action::AtPlayhead);
                ui.close_menu();
            }
            if ui
                .button(format!("Insert {files} as Tracks"))
                .on_hover_text(tr("Each on its own new track at the start, named without a leading speaker number"))
                .clicked()
            {
                *act = Some(Action::AsTracks);
                ui.close_menu();
            }
            if ui
                .button(tr("Separate into Stems…"))
                .on_hover_text(tr("Opens the AI Stems panel, to pick a model for the picked files"))
                .clicked()
            {
                *act = Some(Action::Stems(id));
                ui.close_menu();
            }
            if n == 2
                && ui
                    .button(tr("Sync Recordings..."))
                    .on_hover_text(tr("Two versions of one recording, from different tapes: makes a copy of one that keeps in step with the other"))
                    .clicked()
            {
                *act = Some(Action::Sync);
                ui.close_menu();
            }
            ui.separator();
            let all = st.files_ui.picked_items();
            let label = if all.len() > 1 {
                format!("Close {} Picked", all.len())
            } else {
                format!("Close {files}")
            };
            if ui.button(label).clicked() {
                *act = Some(Action::Close(if all.is_empty() { vec![row.item] } else { all }));
                ui.close_menu();
            }
            if ui.button(tr("Remove Unused Files")).clicked() {
                *act = Some(Action::RemoveUnused);
                ui.close_menu();
            }
            if ui.button(tr("Select All")).clicked() {
                *act = Some(Action::SelectAll);
                ui.close_menu();
            }
            if let Some(p) = st.doc_by_id(id).and_then(|d| d.path.clone()) {
                if ui.button(tr("Show in File Manager")).clicked() {
                    crate::sessions::reveal(&p);
                    ui.close_menu();
                }
            }
        }
        (Kind::Session { parked }, Item::Session(k)) => {
            let label = if parked.is_none() {
                "Show in Multitrack"
            } else {
                "Switch to This Session"
            };
            if ui.button(label).clicked() {
                *act = Some(Action::Session(k, SessionAct::Switch));
                ui.close_menu();
            }
            if ui.button(tr("Save")).clicked() {
                *act = Some(Action::Session(k, SessionAct::Save));
                ui.close_menu();
            }
            if ui.button(tr("Close Session")).clicked() {
                *act = Some(Action::Close(vec![row.item]));
                ui.close_menu();
            }
            let file = match parked {
                Some(i) => st.sessions.parked.get(i).and_then(|p| p.path.clone()),
                None => st.session_path.clone(),
            };
            if let Some(p) = file {
                if ui.button(tr("Show in File Manager")).clicked() {
                    crate::sessions::reveal(&p);
                    ui.close_menu();
                }
            }
            if ui.button(tr("Close All Sessions")).clicked() {
                *act = Some(Action::Session(k, SessionAct::CloseAll));
                ui.close_menu();
            }
        }
        (Kind::Midi { track }, Item::Midi(id)) => {
            if ui.button(tr("Open in Piano Roll")).clicked() {
                *act = Some(Action::OpenMidi(id));
                ui.close_menu();
            }
            if ui.button(tr("Show in Multitrack")).clicked() {
                *act = Some(Action::ShowMidi(id, track));
                ui.close_menu();
            }
            ui.separator();
            if ui
                .button(tr("Remove from Session"))
                .on_hover_text(tr("Undo brings it back"))
                .clicked()
            {
                *act = Some(Action::Close(vec![row.item]));
                ui.close_menu();
            }
        }
        _ => {}
    });

    // The channels of an expanded file.
    if let Item::Doc(id) = row.item {
        if toggle_open && !st.files_ui.expanded.remove(&id) {
            st.files_ui.expanded.insert(id);
        }
        if st.files_ui.expanded.contains(&id) {
            for ch in 0..row.ch {
                let (r, _) = ui.allocate_exact_size(vec2(cw, ROW_H), Sense::hover());
                let clip = Rect::from_min_max(
                    pos2(r.left() + INDENT + 14.0, r.top()),
                    pos2(r.left() + name_w - 4.0, r.bottom()),
                );
                ui.painter_at(clip).text(
                    pos2(clip.left(), clip.center().y),
                    Align2::LEFT_CENTER,
                    format!(
                        "{}: {}",
                        ch + 1,
                        crate::waveform::channel_long_name_in(row.ch, row.mask, ch)
                    ),
                    FontId::proportional(11.5),
                    c(th.text_dim),
                );
            }
        }
    }
    rect
}

fn session_act(st: &mut State, key: u64, a: SessionAct) {
    let parked = st.sessions.parked.iter().position(|p| p.key == key);
    match a {
        SessionAct::Switch => match parked {
            Some(i) => st.switch_session(i),
            None => st.mode = Mode::Multitrack,
        },
        SessionAct::Save => {
            if let Some(i) = parked {
                st.switch_session(i);
            }
            st.save_front(false);
        }
        SessionAct::CloseAll => {
            st.close_all_sessions();
        }
    }
}

/// Closes every picked row (Delete after a click in the panel).
pub fn close_picked(st: &mut State) -> bool {
    let items = st.files_ui.picked_items();
    close_items(st, items)
}

/// Closes `items`: the files first (asking once to save the edited
/// ones), then the MIDI clips go from the session (one undoable step),
/// then the sessions, each asking to be saved. False when cancelled
/// (what was closed before stays closed).
/// MIDI clips dragged from the Files panel and let go at `at` seconds over
/// `track`: copies of them, one after another from there, on that track
/// when it is a MIDI track, otherwise on a new MIDI track. One undo step;
/// the copies are selected. How many went in.
pub fn drop_midi(st: &mut State, ids: &[ClipId], track: Option<TrackId>, at: f64) -> usize {
    use af2_core::TrackKind;
    let clips: Vec<af2_core::midi::MidiClip> = ids
        .iter()
        .filter_map(|id| st.session.find_midi(*id))
        .map(|(ti, ci)| st.session.tracks[ti].midi[ci].clone())
        .collect();
    if clips.is_empty() {
        return 0;
    }
    let before = st.session.clone();
    let ti = match track.and_then(|id| st.session.track_index(id)) {
        Some(ti) if st.session.tracks[ti].kind == TrackKind::Midi => ti,
        _ => {
            st.session.add_track_of(TrackKind::Midi);
            let n = st.session.tracks.len() - 1;
            let cols = &st.theme.track_colors;
            if !cols.is_empty() {
                st.session.tracks[n].color = cols[n % cols.len()];
            }
            n
        }
    };
    let tempo = st.session.tempo.clone();
    // MIDI clips sit on whole beats.
    let mut beat = tempo.beats(at.max(0.0)).round().max(0.0);
    let mut placed = Vec::new();
    for mut c in clips {
        let id = st.session.alloc_id();
        let len = c.end_beats(&tempo) - c.start;
        c.id = id;
        c.ext_id = None;
        c.start = beat;
        beat += len.max(0.0);
        st.session.tracks[ti].midi.push(c);
        placed.push(id);
    }
    let n = placed.len();
    st.selected_track = Some(st.session.tracks[ti].id);
    st.selected_clip = placed.first().copied();
    st.clip_sel = placed.clone();
    st.commit_session(
        if n > 1 {
            "Add MIDI clips"
        } else {
            "Add MIDI clip"
        },
        before,
    );
    n
}

/// Takes `items` off the Files panel. Sessions go before files, so a file
/// only they play goes with them; nothing more goes once one is kept.
pub fn close_items(st: &mut State, items: Vec<Item>) -> bool {
    let front = items.contains(&Item::Session(st.sessions.key)) && !st.front_is_blank();
    let midi: Vec<ClipId> = items
        .iter()
        .filter_map(|i| match i {
            Item::Midi(m) => Some(*m),
            _ => None,
        })
        .collect();
    // (A session that goes takes its MIDI clips along.)
    if !midi.is_empty() && !front {
        remove_midi(st, &midi);
    }
    for it in &items {
        let Item::Session(key) = *it else { continue };
        let ok = if st.sessions.key == key && !st.front_is_blank() {
            st.close_front()
        } else if let Some(i) = st.sessions.parked.iter().position(|p| p.key == key) {
            st.close_parked(i)
        } else {
            true
        };
        if !ok {
            return false;
        }
        st.files_ui.others.retain(|x| *x != *it);
    }
    let docs: Vec<DocId> = items
        .iter()
        .filter_map(|i| match i {
            Item::Doc(d) if st.doc_by_id(*d).is_some() => Some(*d),
            _ => None,
        })
        .collect();
    docs.is_empty() || close_files(st, docs)
}

/// Takes MIDI clips out of the session, as one undoable step.
fn remove_midi(st: &mut State, ids: &[ClipId]) {
    let before = st.session.clone();
    for &id in ids {
        if let Some((ti, ci)) = st.session.find_midi(id) {
            st.session.tracks[ti].midi.remove(ci);
        }
        if st.piano_clip == Some(id) {
            st.piano_clip = None;
        }
        st.files_ui.others.retain(|x| *x != Item::Midi(id));
    }
    if st.session != before {
        let label = if ids.len() == 1 {
            "Remove MIDI Clip"
        } else {
            "Remove MIDI Clips"
        };
        st.commit_session(label, before);
    }
}

/// Closes `ids`, first asking to save any with unsaved edits (Save
/// writes each in place; one that does not save stays open; Cancel
/// closes nothing and gives false).
pub fn close_files(st: &mut State, ids: Vec<crate::state::DocId>) -> bool {
    // The ones open sessions play stay, and a window says which and why.
    let (used, ids): (Vec<_>, Vec<_>) = ids.into_iter().partition(|&d| st.doc_used(d));
    st.files_ui.in_use = used;
    let edited: Vec<_> = ids
        .iter()
        .copied()
        .filter(|&d| st.doc_by_id(d).is_some_and(|x| x.dirty))
        .collect();
    let mut saving = false;
    if !edited.is_empty() {
        let what = if edited.len() == 1 {
            st.doc_by_id(edited[0])
                .map_or("this file".into(), |d| format!("\"{}\"", d.name))
        } else {
            format!("{} edited files", edited.len())
        };
        match crate::sessions::ask_save(&format!("{what} before closing")) {
            crate::sessions::Answer::Save => {
                saving = true;
                let was = st.current;
                for &d in &edited {
                    st.current = Some(d);
                    crate::export::save_in_place(st);
                }
                st.current = was.filter(|w| st.doc_by_id(*w).is_some());
            }
            crate::sessions::Answer::Discard => {}
            crate::sessions::Answer::Cancel => return false,
        }
    }
    for d in ids {
        // Discard closes edited files as they are; after Save, one that
        // still has edits (its save failed or was cancelled) stays open.
        let unsaved = saving && st.doc_by_id(d).is_some_and(|x| x.dirty);
        if !unsaved {
            st.close_doc(d);
        }
    }
    true
}

/// The clips of open sessions that play `doc`: each session's name and how
/// many (the one in front first).
fn clips_of(st: &State, doc: DocId) -> Vec<(String, usize)> {
    let count = |s: &af2_core::Session, docs: &HashMap<af2_core::MediaId, DocId>| {
        s.tracks.iter().flat_map(|t| &t.clips).filter(|c| docs.get(&c.media) == Some(&doc)).count()
    };
    std::iter::once((st.session.name.clone(), count(&st.session, &st.media_docs)))
        .chain(st.sessions.parked.iter().map(|p| (p.session.name.clone(), count(&p.session, &p.media_docs))))
        .filter(|(_, n)| *n > 0)
        .collect()
}

/// Why files could not be closed: what plays them, and what can be done.
pub fn in_use_window(ctx: &egui::Context, st: &mut State) {
    let used: Vec<DocId> = st.files_ui.in_use.iter().copied().filter(|&d| st.doc_used(d)).collect();
    if used.is_empty() {
        st.files_ui.in_use.clear();
        return;
    }
    let th = st.theme.clone();
    // Clips of a session that isn't in front are not touched from here.
    let elsewhere = used.iter().any(|&d| {
        st.sessions
            .parked
            .iter()
            .any(|p| p.session.tracks.iter().flat_map(|t| &t.clips).any(|c| p.media_docs.get(&c.media) == Some(&d)))
    });
    let (mut open, mut keep, mut remove, mut show) = (true, false, false, false);
    let title = if used.len() == 1 { tr("File in Use") } else { tr("Files in Use") };
    crate::ui::popup(ctx, egui::Id::new(("af2-popup", "files_panel.rs", "in-use")), title)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_max_width(440.0);
            ui.label(if used.len() == 1 {
                tr("This file can't be removed while a session plays it:")
            } else {
                tr("These files can't be removed while a session plays them:")
            });
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                for &d in &used {
                    let Some(name) = st.doc_by_id(d).map(|x| x.name.clone()) else { continue };
                    ui.label(RichText::new(name).strong());
                    for (session, n) in clips_of(st, d) {
                        ui.label(RichText::new(tr!("Clips in \u{201c}{0}\u{201d}: {1}", session, n)).color(c(th.text_dim)));
                    }
                }
            });
            ui.add_space(4.0);
            ui.label(RichText::new(tr("Removing it from here never deletes the file on disk.")).size(11.0).color(c(th.text_dim)));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                keep = ui.button(tr("Keep")).clicked();
                show = ui.add_enabled(!elsewhere, egui::Button::new(tr("Show Clips"))).clicked();
                remove = ui
                    .add_enabled(!elsewhere, egui::Button::new(tr("Remove Clips and File")))
                    .on_hover_text(tr("Takes its clips off the tracks, then closes the file. Undo brings the clips back once the file is open again."))
                    .on_disabled_hover_text(tr("Another open session plays it: switch to that session or close it first."))
                    .clicked();
            });
        });
    let front: Vec<ClipId> = st
        .session
        .tracks
        .iter()
        .flat_map(|t| &t.clips)
        .filter(|c| st.media_docs.get(&c.media).is_some_and(|d| used.contains(d)))
        .map(|c| c.id)
        .collect();
    if show {
        st.mode = Mode::Multitrack;
        st.selected_clip = front.first().copied();
        st.clip_sel = front;
    } else if remove {
        let before = st.session.clone();
        for t in &mut st.session.tracks {
            t.clips.retain(|c| !front.contains(&c.id));
        }
        st.selected_clip = None;
        st.clip_sel.clear();
        st.commit_session("Remove Clips", before);
        st.files_ui.in_use.clear();
        close_files(st, used);
        return;
    }
    if !open || keep || show {
        st.files_ui.in_use.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_sort_up_down_then_opening_order() {
        let s = next_sort(None, Col::Name);
        assert_eq!(s, Some((Col::Name, false)));
        let s = next_sort(s, Col::Name);
        assert_eq!(s, Some((Col::Name, true)));
        assert_eq!(next_sort(s, Col::Name), None);
        assert_eq!(next_sort(s, Col::Duration), Some((Col::Duration, false)));
    }

    #[test]
    fn clicks_pick_rows_of_every_kind() {
        let order = [
            Item::Session(7),
            Item::Doc(5),
            Item::Doc(3),
            Item::Doc(9),
            Item::Midi(1),
        ];
        let mut f = FilesUi::default();
        f.click(&order, Item::Doc(3), false, false);
        assert_eq!(f.selected, [3]);
        // Shift: the run from the anchor, either way, across kinds.
        f.click(&order, Item::Midi(1), false, true);
        assert_eq!(f.selected, [3, 9]);
        assert_eq!(f.others, [Item::Midi(1)]);
        f.click(&order, Item::Session(7), false, true);
        assert_eq!(f.selected, [5, 3]);
        assert_eq!(f.others, [Item::Session(7)]);
        // Ctrl adds and removes.
        f.click(&order, Item::Doc(9), true, false);
        assert_eq!(f.picked_in(&[5, 3, 9]), [5, 3, 9]);
        f.click(&order, Item::Doc(3), true, false);
        assert_eq!(f.picked_in(&[5, 3, 9]), [5, 9]);
        assert!(f.is_picked(Item::Session(7)));
        f.forget(9);
        assert_eq!(f.selected, [5]);
        assert_eq!(range_select(&[5, 3, 9], 42, 9), [9]);
        // A plain click picks one alone.
        f.click(&order, Item::Midi(1), false, false);
        assert_eq!(f.picked_items(), [Item::Midi(1)]);
    }

    #[test]
    fn bit_depths_are_read_from_wav_and_flac_headers() {
        let dir = crate::feature_tests::folder("files-panel-bits");
        let buf = af2_core::AudioBuffer::new(48_000, 2, 100);
        let w16 = dir.join("a.wav");
        af2_io::write_wav(&w16, &buf, af2_io::WavFormat::Pcm16).unwrap();
        assert_eq!(probe_bits(&w16).as_deref(), Some("16"));
        let wf = dir.join("b.wav");
        af2_io::write_wav(&wf, &buf, af2_io::WavFormat::Float32).unwrap();
        assert_eq!(probe_bits(&wf).as_deref(), Some("32 (float)"));
        let fl = dir.join("c.flac");
        crate::new_dialogs::write_lossless(&fl, &buf, 24).unwrap();
        assert_eq!(probe_bits(&fl).as_deref(), Some("24"));
        assert_eq!(channels_label(2), "Stereo");
        assert_eq!(channels_label(6), "5.1");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod close_tests {
    use super::*;
    use af2_core::AudioBuffer;

    /// A session and the file only it plays, removed together, both go.
    #[test]
    fn a_session_and_its_file_go_together() {
        let mut st = State::new();
        st.engine = None;
        let id = st.add_doc("take.wav".into(), None, af2_core::AudioBuffer::new(48_000, 1, 4_800));
        st.session.tracks.clear();
        let t = st.add_track_kind(af2_core::TrackKind::Audio);
        st.place_doc(id, t, 0.0);
        st.session_dirty = false;
        let key = st.sessions.key;
        assert!(st.doc_used(id) && !st.front_is_blank());
        assert!(close_items(&mut st, vec![Item::Doc(id)]));
        assert_eq!(st.files_ui.in_use, [id], "alone, the file stays");
        assert!(close_items(&mut st, vec![Item::Doc(id), Item::Session(key)]));
        assert!(st.doc_by_id(id).is_none() && st.files_ui.in_use.is_empty());
        assert!(st.sessions.key != key || st.front_is_blank());
    }

    #[test]
    fn delete_closes_the_picked_unedited_files_only() {
        let mut st = State::new();
        let a = st.add_doc("a".into(), None, AudioBuffer::new(48_000, 2, 100));
        let b = st.add_doc("b".into(), None, AudioBuffer::new(48_000, 2, 100));
        let c = st.add_doc("c".into(), None, AudioBuffer::new(48_000, 2, 100));
        st.files_ui.selected = vec![a, c];
        let picked = st.files_ui.selected.clone();
        close_files(&mut st, picked);
        assert!(st.doc_by_id(a).is_none() && st.doc_by_id(c).is_none());
        assert!(st.doc_by_id(b).is_some());
        assert!(
            st.files_ui.selected.is_empty(),
            "closed files are no longer picked"
        );
    }

    #[test]
    fn closing_picked_rows_takes_files_and_midi_clips_together() {
        let mut st = State::new();
        let a = st.add_doc("a".into(), None, AudioBuffer::new(48_000, 2, 100));
        let b = st.add_doc("b".into(), None, AudioBuffer::new(48_000, 2, 100));
        let t = st.add_track_kind(af2_core::TrackKind::Midi);
        let id = st.session.alloc_id();
        st.session
            .track_mut(t)
            .unwrap()
            .midi
            .push(af2_core::midi::MidiClip::new(id, "Riff", 0.0, 4.0));
        st.files_ui.set_picked([Item::Doc(a), Item::Midi(id)]);
        assert!(close_picked(&mut st));
        assert!(st.doc_by_id(a).is_none() && st.doc_by_id(b).is_some());
        assert!(
            st.session.find_midi(id).is_none(),
            "the clip left the session"
        );
        assert!(!st.files_ui.any_picked());
        // One undo brings the clip back.
        st.mode = Mode::Multitrack;
        st.undo();
        assert!(st.session.find_midi(id).is_some());
    }
}

#[cfg(test)]
mod panel_tests {
    use super::*;
    use crate::feature_tests::Ui;
    use af2_core::AudioBuffer;

    fn draw(ui: &mut Ui, st: &mut State, events: Vec<egui::Event>) {
        ui.panel(events, |ui| files(ui, st));
    }

    fn click(ui: &mut Ui, st: &mut State, at: egui::Pos2) {
        draw(ui, st, vec![egui::Event::PointerMoved(at)]);
        draw(ui, st, vec![Ui::press(at, true)]);
        draw(ui, st, vec![Ui::press(at, false)]);
    }

    #[test]
    fn every_row_has_a_close_button_and_files_show_their_channels() {
        let mut st = State::new();
        st.add_doc("a.wav".into(), None, AudioBuffer::new(48_000, 2, 480));
        st.add_doc("b.wav".into(), None, AudioBuffer::new(48_000, 1, 480));
        let t = st.add_track_kind(af2_core::TrackKind::Midi);
        let id = st.session.alloc_id();
        st.session
            .track_mut(t)
            .unwrap()
            .midi
            .push(af2_core::midi::MidiClip::new(id, "Riff", 0.0, 4.0));
        let mut ui = Ui::new(420.0, 600.0);
        draw(&mut ui, &mut st, vec![]);
        draw(&mut ui, &mut st, vec![]);
        let texts = ui.texts();
        let rows = texts
            .iter()
            .filter(|t| *t == "a.wav" || *t == "b.wav" || t.contains("MIDI"))
            .count();
        let closes = texts.iter().filter(|t| *t == "×").count();
        assert!(rows >= 3 && closes >= rows, "{texts:?}");
        assert!(
            !texts.iter().any(|t| t.starts_with("Drop audio files")),
            "no hint while files are listed: {texts:?}"
        );
        // The headings Audition has, by the panel's width.
        for h in ["Name", "Status", "Duration", "Sample Rate", "Channels"] {
            assert!(texts.iter().any(|t| t == h), "{h}: {texts:?}");
        }
        assert!(texts.iter().any(|t| t == "Stereo") && texts.iter().any(|t| t == "48000 Hz"));
        // ▸ lists a file's channels.
        let a = ui.find("a.wav").unwrap();
        let arrow = egui::pos2(7.0, a.y);
        click(&mut ui, &mut st, arrow);
        draw(&mut ui, &mut st, vec![]);
        let texts = ui.texts();
        assert!(texts.iter().any(|t| t == "1: Left"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "2: Right"), "{texts:?}");
    }

    #[test]
    fn only_the_open_row_is_active_and_a_band_picks_many() {
        let mut st = State::new();
        let a = st.add_doc("a.wav".into(), None, AudioBuffer::new(48_000, 2, 480));
        let b = st.add_doc("b.wav".into(), None, AudioBuffer::new(48_000, 2, 480));
        let c = st.add_doc("c.wav".into(), None, AudioBuffer::new(48_000, 2, 480));
        st.current = Some(b);
        st.mode = Mode::Waveform;
        assert_eq!(active_item(&st), Some(Item::Doc(b)));
        st.mode = Mode::Multitrack;
        // A session with nothing in it is not listed, so nothing is active.
        assert_eq!(active_item(&st), None);
        st.mode = Mode::Waveform;
        let mut ui = Ui::new(420.0, 600.0);
        draw(&mut ui, &mut st, vec![]);
        draw(&mut ui, &mut st, vec![]);
        let pa = ui.find("a.wav").unwrap();
        let pc = ui.find("c.wav").unwrap();
        // From the blank space under the rows up over all three.
        let from = egui::pos2(200.0, pc.y + 80.0);
        let to = egui::pos2(200.0, pa.y - 2.0);
        draw(&mut ui, &mut st, vec![egui::Event::PointerMoved(from)]);
        draw(&mut ui, &mut st, vec![Ui::press(from, true)]);
        for k in 1..=8 {
            let p = from + (to - from) * (k as f32 / 8.0);
            draw(&mut ui, &mut st, vec![egui::Event::PointerMoved(p)]);
        }
        draw(&mut ui, &mut st, vec![Ui::press(to, false)]);
        draw(&mut ui, &mut st, vec![]);
        assert_eq!(st.files_ui.picked_in(&[a, b, c]), [a, b, c]);
        // A click in blank space lets them go.
        click(&mut ui, &mut st, from);
        assert!(!st.files_ui.any_picked());
        // A band starts from a row's top edge too, not only the 2 px gap.
        let from = egui::pos2(200.0, pa.y - 8.0);
        let to = egui::pos2(220.0, pc.y);
        draw(&mut ui, &mut st, vec![egui::Event::PointerMoved(from)]);
        draw(&mut ui, &mut st, vec![Ui::press(from, true)]);
        for k in 1..=8 {
            let p = from + (to - from) * (k as f32 / 8.0);
            draw(&mut ui, &mut st, vec![egui::Event::PointerMoved(p)]);
        }
        draw(&mut ui, &mut st, vec![Ui::press(to, false)]);
        draw(&mut ui, &mut st, vec![]);
        assert_eq!(st.files_ui.picked_in(&[a, b, c]), [a, b, c], "from a row's edge");
        // ...yet a click on that edge still picks the row alone.
        click(&mut ui, &mut st, egui::pos2(200.0, pc.y + 80.0));
        assert!(!st.files_ui.any_picked());
        click(&mut ui, &mut st, egui::pos2(200.0, pa.y - 8.0));
        draw(&mut ui, &mut st, vec![]);
        assert_eq!(st.files_ui.picked_in(&[a, b, c]), [a], "a click on a row's edge");
        // Ctrl+A in the panel picks everything listed.
        click(&mut ui, &mut st, egui::pos2(200.0, pc.y + 80.0));
        assert!(!st.files_ui.any_picked());
        st.files_ui.select_all = true;
        draw(&mut ui, &mut st, vec![]);
        assert_eq!(st.files_ui.picked_in(&[a, b, c]), [a, b, c], "Ctrl+A");
    }

    #[test]
    fn dragging_beside_the_panel_picks_no_files() {
        // The rows run on past a narrow panel's edge; a knob dragged in the
        // panel beside it, level with a row's edge, must not start a band.
        let mut st = State::new();
        let a = st.add_doc("a.wav".into(), None, AudioBuffer::new(48_000, 2, 480));
        let b = st.add_doc("b.wav".into(), None, AudioBuffer::new(48_000, 2, 480));
        let mut ui = Ui::new(800.0, 600.0);
        let mut knob_dragged = false;
        let frame = |ui: &mut Ui, st: &mut State, knob: &mut bool, ev: Vec<egui::Event>| {
            ui.frame(ev, |ctx| {
                egui::SidePanel::left("files")
                    .exact_width(200.0)
                    .resizable(false)
                    .show(ctx, |ui| files(ui, st));
                egui::CentralPanel::default().show(ctx, |ui| {
                    let r = ui.interact(ui.max_rect(), ui.id().with("knob"), egui::Sense::drag());
                    *knob |= r.dragged();
                });
            });
        };
        frame(&mut ui, &mut st, &mut knob_dragged, vec![]);
        frame(&mut ui, &mut st, &mut knob_dragged, vec![]);
        let pa = ui.find("a.wav").unwrap();
        let from = egui::pos2(500.0, pa.y - 8.0);
        let to = egui::pos2(520.0, pa.y + 40.0);
        frame(&mut ui, &mut st, &mut knob_dragged, vec![egui::Event::PointerMoved(from)]);
        frame(&mut ui, &mut st, &mut knob_dragged, vec![Ui::press(from, true)]);
        for k in 1..=8 {
            let p = from + (to - from) * (k as f32 / 8.0);
            frame(&mut ui, &mut st, &mut knob_dragged, vec![egui::Event::PointerMoved(p)]);
        }
        frame(&mut ui, &mut st, &mut knob_dragged, vec![Ui::press(to, false)]);
        assert!(knob_dragged, "the knob got the drag");
        assert!(st.files_ui.picked_in(&[a, b]).is_empty(), "no files picked");
    }
}

#[cfg(test)]
mod columns_tests {
    use super::*;

    fn widths(c: &Columns) -> Vec<(Col, f32)> {
        c.spans().iter().map(|&(col, a, b)| (col, b - a)).collect()
    }

    #[test]
    fn a_narrow_panel_keeps_every_column_and_scrolls() {
        let c = Columns::from_prefs(&[]);
        let all: Vec<Col> = c.spans().iter().map(|s| s.0).collect();
        assert_eq!(all[0], Col::Name);
        assert_eq!(&all[1..], &DEFAULT_COLS[..]);
        // The same columns whatever the panel's width; past it the
        // content runs on (to be clipped and scrolled), never squeezed.
        for panel in [120.0, 300.0, 2000.0] {
            let again = Columns::from_prefs(&[]);
            assert_eq!(again.spans(), c.spans(), "{panel}");
            assert_eq!(again.content_width(panel), c.total().max(panel));
        }
        assert!(c.content_width(200.0) > 200.0);
        // Chosen columns stay too, however narrow.
        let chosen = vec![
            ("name".to_string(), 200.0),
            ("path".into(), 300.0),
            ("status".into(), 60.0),
        ];
        let c = Columns::from_prefs(&chosen);
        assert_eq!(
            widths(&c),
            vec![(Col::Name, 200.0), (Col::Path, 300.0), (Col::Status, 60.0)]
        );
        assert_eq!(c.content_width(150.0), 560.0);
    }

    #[test]
    fn each_divider_sizes_the_column_to_its_left() {
        let mut c = Columns::from_prefs(&[]);
        let before = widths(&c);
        // The divider right of Name: Name grows, Status keeps its width
        // and moves right.
        c.resize(0, 30.0);
        let after = widths(&c);
        assert_eq!(after[0].1, before[0].1 + 30.0);
        assert_eq!(after[1], before[1]);
        assert_eq!(c.spans()[1].1, before[0].1 + 30.0);
        // The divider right of Status sizes Status alone.
        c.resize(1, -10.0);
        let w2 = widths(&c);
        assert_eq!(w2[1].1, before[1].1 - 10.0);
        assert_eq!(w2[0].1, after[0].1);
        assert_eq!(&w2[2..], &before[2..]);
        // Not past the narrowest.
        c.resize(0, -10_000.0);
        assert_eq!(c.name, NAME_MIN);
        c.resize(2, -10_000.0);
        assert_eq!(widths(&c)[2].1, COL_MIN);
    }

    #[test]
    fn widths_are_kept_in_the_preference() {
        let mut c = Columns::from_prefs(&[]);
        c.resize(0, 44.0);
        c.resize(3, 12.0);
        let saved = c.to_prefs();
        assert_eq!(saved[0].0, "name");
        assert_eq!(Columns::from_prefs(&saved), c);
        // A preference from before the Name width was kept still reads.
        let old = vec![("status".to_string(), 50.0), ("duration".into(), 70.0)];
        let c = Columns::from_prefs(&old);
        assert_eq!(c.name, Col::Name.default_width());
        assert_eq!(c.cols, vec![(Col::Status, 50.0), (Col::Duration, 70.0)]);
        // Only a Name width saved: no optional columns chosen.
        let c = Columns::from_prefs(&[("name".to_string(), 180.0)]);
        assert!(c.cols.is_empty());
        assert_eq!(c.name, 180.0);
    }
}

/// Drops from the Files panel onto the Multitrack, through whole frames of
/// the real window (`App::update_ui`: the theme's columns, bars, backdrop,
/// docked panels and overlays all drawn), with each kind of theme.
#[cfg(test)]
mod app_drop_tests {
    use crate::state::{Mode, State};
    use crate::theme::Theme;
    use crate::ui::App;
    use egui::{pos2, vec2, Event, PointerButton, Pos2, Rect};

    const W: f32 = 1600.0;
    const H: f32 = 1000.0;

    struct Win {
        ctx: egui::Context,
        app: App,
        t: f64,
        texts: Vec<(String, Rect)>,
        /// Draw a layer over the Multitrack after the app's frame (as a
        /// decoration on top would be): a widget in it, hovered or not.
        overlay: bool,
    }

    fn press(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        }
    }

    impl Win {
        fn new(theme: Theme) -> Win {
            let mut st = State::new();
            st.prefs.snap_ruler = false;
            st.prefs.splashes = false;
            st.new_session(None);
            st.mode = Mode::Multitrack;
            st.show_theme(theme);
            // Fonts in before the first frame, as the app does at start.
            let ctx = egui::Context::default();
            st.theme.apply(&ctx);
            st.theme_changed = false;
            Win {
                ctx,
                app: App::headless(st),
                t: 100.0,
                texts: Vec::new(),
                overlay: false,
            }
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.t += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(W, H))),
                events,
                time: Some(self.t),
                ..Default::default()
            };
            let app = &mut self.app;
            let overlay = self.overlay;
            let out = self.ctx.run(input, |ctx| {
                app.update_ui(ctx);
                if overlay {
                    egui::Area::new(egui::Id::new("test-overlay"))
                        .order(egui::Order::Foreground)
                        .interactable(false)
                        .fixed_pos(pos2(340.0, 0.0))
                        .show(ctx, |ui| {
                            ui.allocate_exact_size(vec2(W - 340.0, H), egui::Sense::hover());
                        });
                }
            });
            let mut texts = Vec::new();
            fn walk(s: &egui::Shape, out: &mut Vec<(String, Rect)>) {
                match s {
                    egui::Shape::Text(t) => out.push((
                        t.galley.text().to_string(),
                        t.galley.rect.translate(t.pos.to_vec2()),
                    )),
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                    _ => {}
                }
            }
            for c in &out.shapes {
                walk(&c.shape, &mut texts);
            }
            self.texts = texts;
        }

        /// Where text containing `t` was drawn last frame, in the Files
        /// panel (left of the Multitrack).
        fn row(&self, t: &str) -> Option<Pos2> {
            self.texts
                .iter()
                .find(|x| x.0.contains(t) && x.1.left() < 330.0)
                .map(|x| x.1.center())
        }

        fn drag(&mut self, from: Pos2, to: Pos2, steps: usize) {
            self.frame(vec![Event::PointerMoved(from)]);
            self.frame(vec![press(from, true)]);
            for k in 1..=steps {
                let p = from + (to - from) * (k as f32 / steps as f32);
                self.frame(vec![Event::PointerMoved(p)]);
                // Frames between moves, as an animating theme asks for.
                self.frame(vec![]);
            }
            self.frame(vec![press(to, false)]);
            self.frame(vec![]);
        }

        /// Where on track `i`'s lane to let go: right of its header.
        fn on_lane(&self, i: usize) -> Pos2 {
            let st = &self.app.st;
            let name = &st.session.tracks[i].name;
            let r = self
                .texts
                .iter()
                .find(|x| x.0 == *name && x.1.left() > 330.0)
                .map(|x| x.1)
                .unwrap_or_else(|| panic!("the track's name {name:?} is drawn"));
            pos2(r.left() + st.prefs.header_w + 120.0, r.center().y + 4.0)
        }

        fn settle(&mut self) {
            for _ in 0..6 {
                self.frame(vec![]);
            }
        }
    }

    /// (audio clips, MIDI clips) in the session.
    fn clips(st: &State) -> (usize, usize) {
        (
            st.session.tracks.iter().map(|t| t.clips.len()).sum(),
            st.session.tracks.iter().map(|t| t.midi.len()).sum(),
        )
    }

    /// Drags an audio file's row onto the first lane; the clips after.
    fn drop_audio(theme: Theme, overlay: bool) -> (usize, usize) {
        let mut w = Win::new(theme);
        w.overlay = overlay;
        let mut b = af2_core::AudioBuffer::new(8_000, 1, 16_000);
        b.channels[0]
            .iter_mut()
            .enumerate()
            .for_each(|(i, s)| *s = (i % 40) as f32 / 80.0);
        w.app.st.add_doc("drop-me.wav".into(), None, b);
        w.app.st.mode = Mode::Multitrack;
        w.settle();
        let row = w.row("drop-me.wav").expect("the file's row is listed");
        let to = w.on_lane(0);
        w.drag(row, to, 12);
        for _ in 0..3 {
            w.app.st.finish_batches();
            w.frame(vec![]);
        }
        clips(&w.app.st)
    }

    fn themes() -> Vec<Theme> {
        let all = State::new().themes;
        let mut v = vec![Theme::mall_pastel_95_live(), Theme::mall_pastel_95()];
        v.extend(all.iter().cloned());
        v
    }

    #[test]
    fn an_audio_row_dropped_on_a_track_in_the_whole_window_lands_with_every_theme() {
        let mut failed = Vec::new();
        for th in themes() {
            let name = th.name.clone();
            if drop_audio(th, false).0 != 1 {
                failed.push(name);
            }
        }
        assert!(failed.is_empty(), "no clip landed with: {failed:?}");
    }

    #[test]
    fn a_drop_lands_under_a_layer_drawn_over_the_lanes() {
        // Something drawn on top with a widget in it (a decoration, the
        // dragged row's picture) takes egui's hover from the lanes; the
        // drop still lands where the pointer is.
        for th in [Theme::mall_pastel_95_live(), Theme::mall_pastel_95()] {
            let name = th.name.clone();
            assert_eq!(drop_audio(th, true).0, 1, "{name}");
        }
    }

    #[test]
    fn a_midi_row_dragged_onto_a_midi_track_lands_a_copy_there() {
        for th in [Theme::mall_pastel_95_live(), Theme::mall_pastel_95()] {
            let name = th.name.clone();
            let mut w = Win::new(th);
            let st = &mut w.app.st;
            let t = st.add_track_kind(af2_core::TrackKind::Midi);
            crate::pianoroll::new_clip(st, t, 0.0);
            let ti = st.session.track_index(t).unwrap();
            let clip_name = st.session.tracks[ti].midi[0].name.clone();
            // Only the new MIDI track, so its lane is in view.
            let keep = st.session.tracks[ti].clone();
            st.session.tracks = vec![keep];
            st.piano_clip = None;
            st.want_piano = false;
            w.settle();
            let row = w
                .row(&format!("MIDI {clip_name}"))
                .unwrap_or_else(|| panic!("{name}: the MIDI clip's row is listed"));
            let to = w.on_lane(0);
            w.drag(row, to, 12);
            w.settle();
            let st = &w.app.st;
            assert_eq!(clips(st), (0, 2), "{name}: a copy landed");
            assert_eq!(st.session.tracks.len(), 1, "{name}: on the MIDI track");
            let starts: Vec<f64> = st.session.tracks[0].midi.iter().map(|c| c.start).collect();
            assert!(
                starts.iter().any(|s| *s > 0.0),
                "{name}: at the drop: {starts:?}"
            );
        }
    }

    #[test]
    fn midi_dropped_on_an_audio_track_goes_on_a_new_midi_track() {
        let mut st = State::new();
        st.new_session(None);
        let t = st.add_track_kind(af2_core::TrackKind::Midi);
        crate::pianoroll::new_clip(&mut st, t, 0.0);
        let id = st.session.tracks.iter().find(|x| x.id == t).unwrap().midi[0].id;
        let audio = st
            .session
            .tracks
            .iter()
            .find(|x| x.kind == af2_core::TrackKind::Audio)
            .map(|x| x.id);
        let n = st.session.tracks.len();
        assert_eq!(
            crate::files_panel::drop_midi(&mut st, &[id, id], audio, 2.0),
            2
        );
        assert_eq!(st.session.tracks.len(), n + 1);
        let last = st.session.tracks.last().unwrap();
        assert_eq!(last.kind, af2_core::TrackKind::Midi);
        assert_eq!(last.midi.len(), 2);
        // One after another from the drop, on whole beats.
        let tempo = st.session.tempo.clone();
        assert_eq!(last.midi[0].start, tempo.beats(2.0).round());
        assert_eq!(last.midi[1].start, last.midi[0].end_beats(&tempo));
        assert_ne!(last.midi[0].id, id);
        // One undo step, by its name.
        assert_eq!(st.session_history.undo_label(), Some("Add MIDI clips"));
    }
}
