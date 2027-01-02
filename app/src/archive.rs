// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Session archives (`.audarc`): the session and every piece of audio it
//! uses in one small file that opens anywhere.
//!
//! An archive is a zip holding `session.audfrm`, the audio under `Audio/`,
//! any SoundFonts and impulse responses under `Files/`, and `archive.json`
//! (what made it and how). What goes in:
//! - only the parts of each file that clips play, plus a few seconds of
//!   handle either side; parts far apart become separate files, and media
//!   nothing plays is left out;
//! - audio as FLAC, bit for bit: 16- and 24-bit sources stay exactly as
//!   they were. Float sources become 24-bit FLAC (far below hearing),
//!   unless "keep float audio exact" is on, or they go over full scale;
//!   then they're float WAV, compressed in the zip;
//! - optionally, each track's effects rendered into its audio (MIDI tracks
//!   become audio), so the session sounds right where those effects or
//!   instruments aren't installed, and each bus bounced to a muted track
//!   after it: its inputs through its effects, ready to swap in.
//!
//! Opening an archive unpacks it into a folder beside it (named after
//! it) and opens the session there; opening it again opens that folder's
//! session, with any changes made since.
//!
//! File > Export Session Audio (which took Archive Session's place in the
//! menu, the archive now one of its choices) writes the session's audio
//! out as files: the recordings and imported files as they are, each
//! track alone without its effects, and each track alone with them.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use af2_core::automation::LaneTarget;
use af2_core::{AudioBuffer, MediaId, MediaItem, Session, TrackId, TrackKind};
use serde::{Deserialize, Serialize};

use crate::i18n::tr;
use crate::state::State;

pub const EXT: &str = "audarc";
const FORMAT: &str = "audiform-archive";
const SESSION_FILE: &str = "session.audfrm";
const MANIFEST: &str = "archive.json";
/// Written into the unpacked folder: which archive it came from.
const MARK: &str = ".audarc-id";
/// Stands for the unpacked folder in paths that aren't media (SoundFonts,
/// impulse responses), which are read as they are written.
const HERE: &str = "${AUDARC}";
/// Rendered effects and bounces run on this long after the last sound.
const TAIL: f64 = 6.0;
/// Parts of a file closer than this are kept as one.
const JOIN_GAP: f64 = 10.0;
/// Quieter than this at the ends of a render counts as silence (-110 dB).
const SILENCE: f32 = 3.2e-6;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    /// Keep only the parts of files that clips play.
    pub trim: bool,
    /// Seconds kept either side of what plays, for later edits and fades.
    pub handles: f64,
    /// Parts of clips covered by a clip on top of them (which play
    /// nothing there) are cut away, and clips covered whole left out.
    pub drop_hidden: bool,
    /// Float sources stay float (bigger) instead of 24-bit FLAC.
    pub exact_float: bool,
    /// Each track's effects (and MIDI instruments) rendered into its audio.
    pub commit: bool,
    /// With `commit`: the tracks as they were, muted, after the rendered.
    pub keep_originals: bool,
    /// Each bus rendered to a muted track after it.
    pub bounce_buses: bool,
    /// SoundFonts and impulse responses the session reads.
    pub include_files: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            trim: true,
            handles: 2.0,
            drop_hidden: true,
            exact_float: false,
            commit: false,
            keep_originals: false,
            bounce_buses: true,
            include_files: true,
        }
    }
}

#[derive(Default)]
pub struct ArchiveUi {
    /// File > Export Session Audio is open.
    pub open: bool,
    opts: Option<Options>,
    audio: Option<AudioOptions>,
    /// Where the export goes (None: the session's folder).
    folder: Option<PathBuf>,
    /// An export of the session's audio running.
    pub job: Option<AudioJob>,
}

fn prefs_path() -> PathBuf {
    crate::state::data_dir().join("archive.json")
}

impl ArchiveUi {
    fn opts(&mut self) -> &mut Options {
        self.opts.get_or_insert_with(|| {
            std::fs::read_to_string(prefs_path())
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default()
        })
    }

    fn audio_opts(&mut self) -> &mut AudioOptions {
        self.audio.get_or_insert_with(|| {
            std::fs::read_to_string(audio_prefs_path())
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default()
        })
    }

    fn save(&self) {
        let _ = std::fs::create_dir_all(crate::state::data_dir());
        if let Some(o) = &self.opts {
            if let Ok(t) = serde_json::to_string_pretty(o) {
                let _ = std::fs::write(prefs_path(), t);
            }
        }
        if let Some(o) = &self.audio {
            if let Ok(t) = serde_json::to_string_pretty(o) {
                let _ = std::fs::write(audio_prefs_path(), t);
            }
        }
    }
}

// ------------------------------------------------------------ planning

/// Each media item's played source spans (seconds into the file).
pub fn used_spans(s: &Session) -> HashMap<MediaId, Vec<(f64, f64)>> {
    let mut out: HashMap<MediaId, Vec<(f64, f64)>> = HashMap::new();
    for t in &s.tracks {
        for c in &t.clips {
            let a = c.offset.max(0.0);
            out.entry(c.media)
                .or_default()
                .push((a, a + c.source_len().max(0.0)));
        }
    }
    out
}

/// The spans to keep of a file `dur` seconds long: each widened by
/// `handles`, joined when closer than `gap`, inside the file. With nothing
/// worth cutting (it keeps nearly all of it), the whole file.
pub fn keep_spans(mut spans: Vec<(f64, f64)>, handles: f64, gap: f64, dur: f64) -> Vec<(f64, f64)> {
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (a, b) in spans {
        let (a, b) = ((a - handles).max(0.0), (b + handles).min(dur));
        if b <= a {
            continue;
        }
        match out.last_mut() {
            Some(l) if a - l.1 < gap => l.1 = l.1.max(b),
            _ => out.push((a, b)),
        }
    }
    let kept: f64 = out.iter().map(|(a, b)| b - a).sum();
    if out.is_empty() || kept > dur * 0.95 {
        return vec![(0.0, dur)];
    }
    out
}

/// Takes `hidden` out of `whole`: what's left, in order.
fn subtract(whole: (f64, f64), mut hidden: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    hidden.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = Vec::new();
    let mut at = whole.0;
    for (a, b) in hidden {
        let (a, b) = (a.max(whole.0), b.min(whole.1));
        if b <= a {
            continue;
        }
        if a > at {
            out.push((at, a));
        }
        at = at.max(b);
    }
    if at < whole.1 {
        out.push((at, whole.1));
    }
    out
}

/// Cuts away what clips on top hide, as playback does: a later clip on a
/// track covers the clips under it except under its own fades, and a
/// lower clip still plays through fades of its own; muted clips cover
/// nothing. A clip covered whole goes. A plain clip (no stretch, reverse,
/// clip effects or clip automation, which a cut would change) covered in
/// part keeps only what's heard, plus `handles` either side (still under
/// the cover, so it sounds the same). Returns how many clips went and how
/// many were cut.
pub fn drop_hidden(s: &mut Session, handles: f64) -> (usize, usize) {
    let (mut gone, mut cut) = (0, 0);
    let mut next = s.next_id;
    for t in &mut s.tracks {
        let clips = std::mem::take(&mut t.clips);
        let mut out = Vec::with_capacity(clips.len());
        for (i, c) in clips.iter().enumerate() {
            if c.muted {
                out.push(c.clone());
                continue;
            }
            let end = c.start + c.length;
            let covers: Vec<(f64, f64)> = clips[i + 1..]
                .iter()
                .filter(|u| !u.muted && u.start < end && u.start + u.length > c.start)
                .map(|u| (u.start + u.fade_in, u.start + u.length - u.fade_out))
                .filter(|(a, b)| b > a)
                .collect();
            // Its own fades always play.
            let own: Vec<(f64, f64)> = [(c.start, c.start + c.fade_in), (end - c.fade_out, end)]
                .into_iter()
                .filter(|(a, b)| b > a)
                .collect();
            let hidden: Vec<(f64, f64)> = covers
                .into_iter()
                .flat_map(|h| subtract(h, own.clone()))
                .collect();
            let heard = subtract((c.start, end), hidden.clone());
            if heard.is_empty() {
                gone += 1;
                continue;
            }
            let p = &c.props;
            let plain = p.stretch.mode == af2_core::session::StretchMode::Off
                && !p.reversed
                && p.chain.is_empty()
                && p.lanes.is_empty();
            if hidden.is_empty() || !plain {
                out.push(c.clone());
                continue;
            }
            let mut pieces: Vec<(f64, f64)> = Vec::new();
            for (a, b) in heard {
                let (a, b) = ((a - handles).max(c.start), (b + handles).min(end));
                match pieces.last_mut() {
                    Some(l) if a <= l.1 => l.1 = l.1.max(b),
                    _ => pieces.push((a, b)),
                }
            }
            if pieces.len() == 1 && pieces[0].0 <= c.start && pieces[0].1 >= end {
                out.push(c.clone());
                continue;
            }
            cut += 1;
            for (k, (a, b)) in pieces.iter().copied().enumerate() {
                let mut piece = c.clone();
                if k > 0 {
                    piece.id = next;
                    next += 1;
                    piece.ext_id = None;
                }
                piece.start = a;
                piece.offset = c.offset + (a - c.start);
                piece.length = b - a;
                piece.fade_in = if a <= c.start { c.fade_in } else { 0.0 };
                piece.fade_out = if b >= end { c.fade_out } else { 0.0 };
                out.push(piece);
            }
        }
        t.clips = out;
    }
    s.next_id = next;
    (gone, cut)
}

/// What a track's sound depends on besides its clips: the tracks keying
/// its effects' sidechains.
fn keys(t: &af2_core::session::Track) -> impl Iterator<Item = TrackId> + '_ {
    t.chain
        .iter()
        .chain(t.clips.iter().flat_map(|c| c.props.chain.iter()))
        .filter_map(|s| s.sidechain)
}

/// The session as `target` alone hears it, before its fader: what feeds
/// it (through outputs and sends that are on, as in the mix), its clips,
/// notes and effects with their automation, and the tracks that key its
/// sidechains (heard by the effects, not in the result). Everything else
/// is muted, and what plays only to feed the target goes nowhere else.
pub fn isolate(s: &Session, target: TrackId) -> Session {
    let mut out = s.clone();
    let idx: HashMap<TrackId, usize> = out
        .tracks
        .iter()
        .enumerate()
        .map(|(i, t)| (t.id, i))
        .collect();
    let routes = |t: &af2_core::session::Track| -> Vec<TrackId> {
        t.output
            .into_iter()
            .chain(t.sends.iter().filter(|x| x.enabled).map(|x| x.bus))
            .collect()
    };
    // Feeds the target: walking back from it.
    let mut feeds: HashSet<TrackId> = HashSet::new();
    let mut stack = vec![target];
    while let Some(x) = stack.pop() {
        for t in &out.tracks {
            if t.id != target && routes(t).contains(&x) && feeds.insert(t.id) {
                stack.push(t.id);
            }
        }
    }
    // Needed: the target, what feeds it, sidechain keys and what feeds them.
    let mut needed: HashSet<TrackId> = feeds.clone();
    needed.insert(target);
    let mut stack: Vec<TrackId> = needed.iter().copied().collect();
    while let Some(x) = stack.pop() {
        let Some(&i) = idx.get(&x) else { continue };
        let mut more: Vec<TrackId> = keys(&out.tracks[i]).collect();
        if x != target && !feeds.contains(&x) {
            // A key's own inputs.
            more.extend(
                out.tracks
                    .iter()
                    .filter(|t| routes(t).contains(&x))
                    .map(|t| t.id),
            );
        }
        for k in more {
            if needed.insert(k) {
                stack.push(k);
            }
        }
    }
    // Outputs that must go nowhere land on a muted bus of their own.
    let sink = out.alloc_id();
    for t in &mut out.tracks {
        t.solo = false;
        t.solo_safe = false;
        t.prerender = false;
        if !needed.contains(&t.id) {
            t.mute = true;
            continue;
        }
        if t.id == target {
            t.mute = false;
            t.volume_db = 0.0;
            t.pan = 0.0;
            t.output = None;
            t.sends.clear();
            t.lanes
                .retain(|l| matches!(l.target, LaneTarget::Effect { .. }));
            continue;
        }
        // Feeding tracks reach the target as in the mix; keys reach only
        // what they key (or the buses that make up a key).
        let to_target = feeds.contains(&t.id);
        let keep = |dest: TrackId| {
            if to_target {
                dest == target || feeds.contains(&dest)
            } else {
                needed.contains(&dest) && dest != target && !feeds.contains(&dest)
            }
        };
        if !t.output.is_some_and(keep) {
            t.output = Some(sink);
        }
        for x in &mut t.sends {
            if !keep(x.bus) {
                x.enabled = false;
            }
        }
    }
    let mut bus = out
        .tracks
        .iter()
        .find(|t| t.id == target)
        .cloned()
        .expect("target");
    bus.id = sink;
    bus.name = "Archive sink".into();
    bus.kind = TrackKind::Bus;
    bus.mute = true;
    bus.clips.clear();
    bus.midi.clear();
    bus.chain.clear();
    bus.lanes.clear();
    bus.sends.clear();
    bus.output = None;
    bus.instrument_plugin = None;
    bus.soundfont = None;
    out.tracks.push(bus);
    out.master_db = 0.0;
    out.master_pan = 0.0;
    out.master_mono = false;
    out.master_invert = false;
    out.master_chain.clear();
    out.master_rack = Default::default();
    out.master_lanes.clear();
    out.space = None;
    out
}

/// Tracks whose effects or instrument shape their sound: what "render
/// effects" renders.
pub fn commit_targets(s: &Session) -> Vec<TrackId> {
    s.tracks
        .iter()
        .filter(|t| match t.kind {
            TrackKind::Bus => false,
            TrackKind::Midi => !t.midi.is_empty(),
            TrackKind::Audio => {
                !t.clips.is_empty()
                    && (t.chain.iter().any(|x| !x.bypass)
                        || t.clips
                            .iter()
                            .any(|c| c.props.chain.iter().any(|x| !x.bypass)))
            }
        })
        .map(|t| t.id)
        .collect()
}

/// Buses something plays into.
pub fn bounce_targets(s: &Session) -> Vec<TrackId> {
    s.tracks
        .iter()
        .filter(|b| b.kind == TrackKind::Bus)
        .filter(|b| {
            s.tracks.iter().any(|t| {
                t.id != b.id
                    && (t.output == Some(b.id)
                        || t.sends.iter().any(|x| x.enabled && x.bus == b.id))
            })
        })
        .map(|b| b.id)
        .collect()
}

/// Where a track's sound starts and ends on the timeline.
fn extent(t: &af2_core::session::Track) -> Option<(f64, f64)> {
    let spans = t
        .clips
        .iter()
        .map(|c| (c.start, c.start + c.length))
        .chain(t.midi.iter().map(|m| (m.start, m.start + m.length)));
    spans.fold(None, |acc, (a, b)| match acc {
        None => Some((a, b)),
        Some((x, y)) => Some((x.min(a), y.max(b))),
    })
}

/// The bit depth a buffer's samples were stored at, when every sample is
/// exactly an integer at 16 or 24 bits (as decoded from a PCM file).
pub fn int_depth(buf: &AudioBuffer) -> Option<u16> {
    let fits = |scale: f64| {
        buf.channels.iter().flatten().all(|&s| {
            let v = s as f64 * scale;
            v.fract() == 0.0 && v >= -scale && v < scale
        })
    };
    if fits(32768.0) {
        Some(16)
    } else if fits(8_388_608.0) {
        Some(24)
    } else {
        None
    }
}

/// How a piece of audio is stored, and under which file extension.
fn storage(
    buf: &AudioBuffer,
    exact_float: bool,
) -> (
    af2_io::export::Container,
    af2_io::export::SampleFormat,
    &'static str,
) {
    use af2_io::export::{Container, SampleFormat};
    let over = buf
        .channels
        .iter()
        .flatten()
        .any(|s| s.abs() > 1.0 || !s.is_finite());
    let flac_ok = buf.num_channels() <= 8;
    match int_depth(buf) {
        Some(16) if flac_ok => (Container::Flac, SampleFormat::I16, "flac"),
        Some(24) if flac_ok => (Container::Flac, SampleFormat::I24, "flac"),
        Some(16) => (Container::Wav, SampleFormat::I16, "wav"),
        Some(_) => (Container::Wav, SampleFormat::I24, "wav"),
        None if over || exact_float || !flac_ok => (Container::Wav, SampleFormat::F32, "wav"),
        None => (Container::Flac, SampleFormat::I24, "flac"),
    }
}

fn slice(buf: &AudioBuffer, a: f64, b: f64) -> AudioBuffer {
    let r = buf.rate as f64;
    let n = buf.frames();
    let (i, j) = (
        ((a * r).round() as usize).min(n),
        ((b * r).round() as usize).min(n),
    );
    AudioBuffer {
        rate: buf.rate,
        channels: buf
            .channels
            .iter()
            .map(|c| c[i..j.max(i)].to_vec())
            .map(af2_core::Chan::from).collect(),
    }
}

/// A render with its silent ends cut: the frames dropped from the start,
/// and what's left (None when it's all silence).
fn trim_silence(buf: AudioBuffer) -> Option<(usize, AudioBuffer)> {
    let n = buf.frames();
    let loud = |i: usize| buf.channels.iter().any(|c| c[i].abs() > SILENCE);
    let first = (0..n).find(|&i| loud(i))?;
    let last = (0..n).rev().find(|&i| loud(i))?;
    let channels = buf
        .channels
        .iter()
        .map(|c| c[first..=last].to_vec())
        .map(af2_core::Chan::from).collect();
    Some((
        first,
        AudioBuffer {
            rate: buf.rate,
            channels,
        },
    ))
}

fn file_name(name: &str, used: &mut HashSet<String>, ext: &str) -> String {
    let stem = Path::new(name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| name.to_string());
    let stem: String = af2_io::export::safe_file_name(&stem);
    let stem = if stem.trim().is_empty() {
        "Audio".to_string()
    } else {
        stem
    };
    let mut n = 1;
    loop {
        let f = if n == 1 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem} {n}.{ext}")
        };
        if used.insert(f.to_ascii_lowercase()) {
            return f;
        }
        n += 1;
    }
}

/// Clears every id a saved session matches its file's objects by, so a
/// copy saves as new objects instead of overwriting the original's.
fn fresh_ids(t: &mut af2_core::session::Track) {
    t.ext_id = None;
    for c in &mut t.clips {
        c.ext_id = None;
        for x in &mut c.props.chain {
            x.ext_id = None;
        }
    }
    for m in &mut t.midi {
        m.ext_id = None;
    }
    for x in &mut t.chain {
        x.ext_id = None;
    }
    if let Some(x) = &mut t.instrument_plugin {
        x.ext_id = None;
    }
    for x in &mut t.sends {
        x.ext_id = None;
    }
    for l in &mut t.lanes {
        l.ext_id = None;
    }
}

// ------------------------------------------------------------ building

enum Task {
    Commit(TrackId),
    Bounce(TrackId),
}

struct Render {
    task: Task,
    /// What feeds the track or bus, alone; its program is built on the
    /// worker that renders it (building one loads its effects and
    /// plug-ins, slow on a heavy session, so not on the UI thread).
    session: Session,
    from: f64,
    to: f64,
    /// It plays from the speakers of this layout: rendered on them.
    bed: Option<af2_core::space::SpaceLayout>,
}

/// [`isolate`], on the speakers it plays from in 3D Space if it does.
fn isolate_for(s: &Session, id: TrackId) -> (Session, Option<af2_core::space::SpaceLayout>) {
    let bed = crate::surround::bed_layout(s, id, true);
    let mut out = isolate(s, id);
    out.space = bed;
    (out, bed)
}

/// Everything the background work needs, gathered on the UI thread.
struct Plan {
    session: Session,
    base: Option<serde_json::Value>,
    media: HashMap<MediaId, Arc<AudioBuffer>>,
    renders: Vec<Render>,
    opts: Options,
    out: PathBuf,
    /// Bytes of the files the session used, for the size comparison.
    source_bytes: u64,
}

fn plan(st: &mut State, opts: Options, out: PathBuf) -> Result<Plan, String> {
    crate::plugins::capture_all(st);
    let session = st.session.clone();
    let base = st.session_base.clone();
    let st: &State = st;
    plan_with(session, base, &|m| st.media_buffer(m), opts, out)
}

fn plan_with(
    session: Session,
    base: Option<serde_json::Value>,
    get: &dyn Fn(MediaId) -> Option<Arc<AudioBuffer>>,
    opts: Options,
    out: PathBuf,
) -> Result<Plan, String> {
    let mut media = HashMap::new();
    let mut missing = Vec::new();
    for id in used_spans(&session).keys() {
        match get(*id) {
            Some(b) => {
                media.insert(*id, b);
            }
            None => missing.push(
                session
                    .media(*id)
                    .map(|m| m.name.clone())
                    .unwrap_or_else(|| format!("media {id}")),
            ),
        }
    }
    if !missing.is_empty() {
        missing.sort();
        return Err(format!(
            "These files aren't loaded or can't be found, so the archive can't include them: {}",
            missing.join(", ")
        ));
    }
    let source_bytes = session
        .media
        .iter()
        .filter(|m| media.contains_key(&m.id))
        .filter_map(|m| m.path.as_ref().and_then(|p| std::fs::metadata(p).ok()))
        .map(|m| m.len())
        .sum();
    let mut renders = Vec::new();
    if opts.commit {
        for id in commit_targets(&session) {
            let Some(t) = session.tracks.iter().find(|t| t.id == id) else {
                continue;
            };
            let Some((a, b)) = extent(t) else { continue };
            let (alone, bed) = isolate_for(&session, id);
            renders.push(Render {
                bed,
                task: Task::Commit(id),
                session: alone,
                from: a,
                to: b + TAIL,
            });
        }
        if opts.bounce_buses {
            for id in bounce_targets(&session) {
                let (alone, bed) = isolate_for(&session, id);
                renders.push(Render {
                    bed,
                    task: Task::Bounce(id),
                    session: alone,
                    from: 0.0,
                    to: session.duration() + TAIL,
                });
            }
        }
    }
    Ok(Plan {
        session,
        base,
        media,
        renders,
        opts,
        out,
        source_bytes,
    })
}

/// Renders a track or bus to a stereo buffer; None when cancelled.
fn render(
    r: &Render,
    media: &HashMap<MediaId, Arc<AudioBuffer>>,
    rate: u32,
    cancel: &AtomicBool,
) -> Option<AudioBuffer> {
    // Tails decaying into silence: no slow subnormal arithmetic; and the
    // interface keeps going while it renders.
    af2_engine::denormal::flush_to_zero();
    af2_engine::pool::background_priority();
    let program = af2_engine::mix_program(&r.session, &|m| media.get(&m).cloned(), rate);
    let mut inter: Vec<f32> =
        Vec::with_capacity(((r.to - r.from).max(0.0) * rate as f64) as usize * 2);
    let ch = af2_engine::render_each(program, rate, r.from, r.to, r.bed.is_some(), |b| {
        inter.extend_from_slice(b);
        !cancel.load(Ordering::Relaxed)
    });
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let ch = ch.max(1);
    let frames = inter.len() / ch;
    let mut buf = AudioBuffer::new(rate, ch, frames);
    for (i, f) in inter.chunks_exact(ch).enumerate() {
        for (c, s) in f.iter().enumerate() {
            buf.channels[c][i] = *s;
        }
    }
    Some(buf)
}

/// A track's sound alone as audio, for formats that can't hold its notes
/// or unsaved clips (the .otio copy): (where it starts on the timeline,
/// the render). Before the fader, with its instrument and effects, as
/// the archive commits it. Rendered on a thread of its own so the caller
/// keeps its priority. None when the track has nothing to play.
pub fn render_alone(
    s: &Session,
    id: TrackId,
    get: &dyn Fn(MediaId) -> Option<Arc<AudioBuffer>>,
) -> Option<(f64, AudioBuffer)> {
    let t = s.tracks.iter().find(|t| t.id == id)?;
    let (a, b) = extent(t)?;
    let session = isolate(s, id);
    let media: HashMap<MediaId, Arc<AudioBuffer>> = used_spans(&session)
        .keys()
        .filter_map(|m| get(*m).map(|b| (*m, b)))
        .collect();
    let r = Render {
        bed: None,
        task: Task::Commit(id),
        session,
        from: a,
        to: b + TAIL,
    };
    let rate = s.rate;
    let buf = std::thread::scope(|sc| {
        sc.spawn(|| render(&r, &media, rate, &AtomicBool::new(false)))
            .join()
            .ok()
            .flatten()
    })?;
    // The tail's silence goes; the start stays where the clip begins.
    let last = (0..buf.frames())
        .rev()
        .find(|&i| buf.channels.iter().any(|c| c[i].abs() > SILENCE))?;
    Some((a, slice(&buf, 0.0, (last + 1) as f64 / buf.rate as f64)))
}

pub struct Summary {
    pub bytes: u64,
    pub source_bytes: u64,
    pub files: usize,
    pub committed: usize,
    pub bounced: usize,
}

fn new_media(s: &mut Session, name: String, buf: &AudioBuffer) -> MediaId {
    let id = s.alloc_id();
    s.media.push(MediaItem {
        id,
        name,
        path: None,
        duration: buf.frames() as f64 / buf.rate as f64,
        rate: buf.rate,
        channels: buf.num_channels() as u16,
        ext_id: None,
    });
    id
}

/// A rendered bed's clip plays each channel from its speaker.
fn on_speakers(s: &mut Session, clip: af2_core::ClipId, bed: Option<af2_core::space::SpaceLayout>) {
    if let (Some(l), Some((ti, ci))) = (bed, s.find_clip(clip)) {
        s.tracks[ti].clips[ci].props = crate::surround::bed_props(l);
    }
}

fn build(p: Plan, done: &AtomicU64, cancel: &AtomicBool) -> Result<Summary, String> {
    let Plan {
        mut session,
        base,
        mut media,
        renders,
        opts,
        out,
        source_bytes,
    } = p;
    let rate = session.rate;
    let original = session.clone();
    let step = |n: u64| {
        done.fetch_add(n, Ordering::Relaxed);
    };
    let cancelled = || cancel.load(Ordering::Relaxed);
    let trace = std::env::var_os("AF2_TRACE").is_some();
    let t_start = std::time::Instant::now();
    let lap = |what: &str| {
        if trace {
            eprintln!(
                "archive: {what} at {:.1} s",
                t_start.elapsed().as_secs_f64()
            );
        }
    };

    // 1. Renders, from the session as it was: several at once (each
    // track or bus is independent), then put in, in order.
    let mut committed = 0;
    let mut bounced = 0;
    let outs = parallel(renders.len(), render_workers(&renders, rate), |i| {
        if cancelled() {
            return None;
        }
        let b = render(&renders[i], &media, rate, cancel);
        step(100);
        b
    });
    for (r, buf) in renders.iter().zip(outs) {
        let buf = buf.ok_or("Cancelled.")?;
        let from = r.from;
        let task = match r.task {
            Task::Commit(t) => Task::Commit(t),
            Task::Bounce(t) => Task::Bounce(t),
        };
        let trimmed = trim_silence(buf);
        match task {
            Task::Commit(id) => {
                let Some(i) = session.tracks.iter().position(|t| t.id == id) else {
                    continue;
                };
                let old = original
                    .tracks
                    .iter()
                    .find(|t| t.id == id)
                    .cloned()
                    .expect("track");
                let name = format!("{} (rendered)", old.name);
                let clip_media = trimmed.map(|(lead, b)| {
                    let m = new_media(&mut session, name.clone(), &b);
                    media.insert(m, Arc::new(b));
                    (m, from + lead as f64 / rate as f64)
                });
                let t = &mut session.tracks[i];
                t.chain.clear();
                t.rack = Default::default();
                t.lanes
                    .retain(|l| !matches!(l.target, LaneTarget::Effect { .. }));
                t.clips.clear();
                t.midi.clear();
                t.instrument_plugin = None;
                t.soundfont = None;
                t.instrument = Default::default();
                t.prerender = false;
                if t.kind == TrackKind::Midi {
                    t.kind = TrackKind::Audio;
                }
                if let Some((m, at)) = clip_media {
                    if let Some(c) = session.add_clip(id, m, at) {
                        on_speakers(&mut session, c, r.bed);
                    }
                }
                if opts.keep_originals {
                    let mut copy = old;
                    copy.id = session.alloc_id();
                    copy.name = format!("{} (original)", copy.name);
                    copy.mute = true;
                    copy.solo = false;
                    fresh_ids(&mut copy);
                    let at = session
                        .tracks
                        .iter()
                        .position(|t| t.id == id)
                        .map_or(session.tracks.len(), |i| i + 1);
                    session.tracks.insert(at, copy);
                }
                committed += 1;
            }
            Task::Bounce(id) => {
                let Some((lead, b)) = trimmed else { continue };
                let Some(bus) = original.tracks.iter().find(|t| t.id == id).cloned() else {
                    continue;
                };
                let name = format!("{} (bounce)", bus.name);
                let m = new_media(&mut session, name.clone(), &b);
                media.insert(m, Arc::new(b));
                let t = session.add_track_of(TrackKind::Audio);
                if let Some(c) = session.add_clip(t, m, from + lead as f64 / rate as f64) {
                    on_speakers(&mut session, c, r.bed);
                }
                let mut tr = session.tracks.pop().expect("new track");
                tr.name = name;
                tr.mute = true;
                tr.volume_db = bus.volume_db;
                tr.pan = bus.pan;
                tr.color = bus.color.clone();
                tr.output = bus.output;
                tr.sends = bus.sends.clone();
                tr.lanes = bus
                    .lanes
                    .iter()
                    .filter(|l| matches!(l.target, LaneTarget::Volume | LaneTarget::Pan))
                    .cloned()
                    .collect();
                fresh_ids(&mut tr);
                let at = session
                    .tracks
                    .iter()
                    .position(|t| t.id == id)
                    .map_or(session.tracks.len(), |i| i + 1);
                session.tracks.insert(at, tr);
                bounced += 1;
            }
        }
    }

    lap("renders done");
    // 2. Media: what clips play, cut to size, each as its own file.
    if opts.trim && opts.drop_hidden {
        drop_hidden(&mut session, opts.handles.max(0.0));
    }
    let tmp = out.with_extension("audarc-parts");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("Audio"))
        .map_err(|e| format!("Could not write next to {}: {e}", out.display()))?;
    let cleanup = scopeguard(tmp.clone());
    let spans = used_spans(&session);
    let mut names = HashSet::new();
    let mut entries: Vec<(String, PathBuf, bool)> = Vec::new();
    let mut new_items: Vec<MediaItem> = Vec::new();
    // Old media id and source span -> new media id and its start.
    let mut moves: HashMap<MediaId, Vec<(f64, f64, MediaId)>> = HashMap::new();
    let mut ids: Vec<MediaId> = spans.keys().copied().collect();
    ids.sort_unstable();
    // What each file keeps, named in order; then all encoded at once.
    struct Part {
        mid: MediaId,
        k: usize,
        a: f64,
        b: f64,
        label: String,
        file: String,
        whole: bool,
        last: bool,
    }
    let mut parts: Vec<Part> = Vec::new();
    for &mid in &ids {
        let Some(item) = session.media(mid) else {
            continue;
        };
        let Some(buf) = media.get(&mid) else { continue };
        let dur = buf.frames() as f64 / buf.rate as f64;
        let keep = if opts.trim {
            keep_spans(spans[&mid].clone(), opts.handles.max(0.0), JOIN_GAP, dur)
        } else {
            vec![(0.0, dur)]
        };
        let n = keep.len();
        // FLAC or WAV is decided by the file's samples, the same for
        // every part of it.
        let (_, _, ext) = storage(buf, opts.exact_float);
        for (k, (a, b)) in keep.into_iter().enumerate() {
            let label = if n > 1 {
                format!("{} part {}", item.name, k + 1)
            } else {
                item.name.clone()
            };
            let file = file_name(&label, &mut names, ext);
            parts.push(Part {
                mid,
                k,
                a,
                b,
                label,
                file,
                whole: a <= 0.0 && b >= dur,
                last: k + 1 == n,
            });
        }
    }
    let workers = std::thread::available_parallelism()
        .map_or(2, |n| n.get())
        .clamp(1, 8);
    // Each part: (container, rate, channels, frames), or an error.
    type Wrote = Result<(af2_io::export::Container, u32, usize, usize), String>;
    let written: Vec<Option<Wrote>> = parallel(parts.len(), workers, |i| {
        if cancelled() {
            return None;
        }
        let pt = &parts[i];
        let buf = media.get(&pt.mid)?;
        let cut;
        let part: &AudioBuffer = if pt.whole {
            buf
        } else {
            cut = slice(buf, pt.a, pt.b);
            &cut
        };
        let (container, format, _) = storage(part, opts.exact_float);
        let eo = af2_io::export::Options {
            container,
            format,
            dither: false,
            // Within about 1% of the smallest, several times faster.
            flac_level: 5,
            ..Default::default()
        };
        let r = af2_io::export::export_buffer(
            &tmp.join("Audio").join(&pt.file),
            part,
            &eo,
            &Default::default(),
        )
        .map(|_| (container, part.rate, part.num_channels(), part.frames()));
        if pt.last {
            step(20);
        }
        Some(r)
    });
    if cancelled() {
        return Err("Cancelled.".into());
    }
    for (pt, w) in parts.iter().zip(written) {
        let (container, prate, pch, pframes) = w.ok_or("Cancelled.")??;
        let Some(item) = session.media(pt.mid).cloned() else {
            continue;
        };
        entries.push((
            format!("Audio/{}", pt.file),
            tmp.join("Audio").join(&pt.file),
            container == af2_io::export::Container::Wav,
        ));
        let mut it = item;
        if pt.k > 0 {
            it.id = session.alloc_id();
            it.ext_id = None;
        }
        it.name = pt.label.clone();
        it.path = Some(PathBuf::from(format!("Audio/{}", pt.file)));
        it.rate = prate;
        it.channels = pch as u16;
        it.duration = pframes as f64 / prate.max(1) as f64;
        moves.entry(pt.mid).or_default().push((pt.a, pt.b, it.id));
        new_items.push(it);
    }
    for t in &mut session.tracks {
        for c in &mut t.clips {
            let Some(parts) = moves.get(&c.media) else {
                continue;
            };
            let s = c.offset.max(0.0);
            let (a, _, id) = parts
                .iter()
                .copied()
                .find(|(a, b, _)| s >= *a - 1e-9 && s <= *b)
                .unwrap_or(parts[0]);
            c.media = id;
            c.offset -= a;
        }
    }
    session.media = new_items;
    lap("audio encoded");

    // 3. Other files the session reads.
    let mut files: HashMap<PathBuf, String> = HashMap::new();
    let mut take = |p: &Path, names: &mut HashSet<String>| -> Option<String> {
        if !p.is_file() {
            return None;
        }
        if let Some(n) = files.get(p) {
            return Some(n.clone());
        }
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("bin")
            .to_string();
        let name = format!("Files/{}", file_name(&p.to_string_lossy(), names, &ext));
        files.insert(p.to_path_buf(), name.clone());
        Some(name)
    };
    if opts.include_files {
        for t in &mut session.tracks {
            if let Some(sf) = &mut t.soundfont {
                if let Some(n) = take(&sf.path, &mut names) {
                    sf.path = PathBuf::from(format!("{HERE}/{n}"));
                }
            }
            let slots = t
                .chain
                .iter_mut()
                .chain(t.clips.iter_mut().flat_map(|c| c.props.chain.iter_mut()));
            for slot in slots {
                let Some(data) = &slot.data else { continue };
                let Ok(mut v) = serde_json::from_str::<serde_json::Value>(data) else {
                    continue;
                };
                let Some(p) = v.get("path").and_then(|p| p.as_str()).map(PathBuf::from) else {
                    continue;
                };
                if let Some(n) = take(&p, &mut names) {
                    v["path"] = serde_json::json!(format!("{HERE}/{n}"));
                    slot.data = Some(v.to_string());
                }
            }
        }
    }

    // 4. The session, with paths inside the archive.
    let mut doc = af2_interop::audfrm::export(&mut session, base.as_ref());
    if let Some(list) = doc.get_mut("media").and_then(|m| m.as_array_mut()) {
        for m in list {
            let p = m["path"].clone();
            m["relative_path"] = p;
        }
    }
    let mut text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    text.push('\n');
    let id = archive_id();
    let manifest = serde_json::json!({
        "format": FORMAT,
        "version": 1,
        "id": id,
        "session": original.name,
        "made_by": format!("AudiForm 2 {}", env!("CARGO_PKG_VERSION")),
        "options": opts,
        "rendered_tracks": committed,
        "bus_bounces": bounced,
    });

    // 5. One file.
    let part = out.with_extension("audarc-part");
    let w = std::fs::File::create(&part)
        .map_err(|e| format!("Could not write {}: {e}", part.display()))?;
    let mut z = zip::ZipWriter::new(std::io::BufWriter::new(w));
    let deflate = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(true);
    let stored = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .large_file(true);
    let zerr = |e: zip::result::ZipError| format!("Could not write the archive: {e}");
    let ioerr = |e: std::io::Error| format!("Could not write the archive: {e}");
    z.start_file(MANIFEST, deflate).map_err(zerr)?;
    z.write_all(
        serde_json::to_string_pretty(&manifest)
            .unwrap_or_default()
            .as_bytes(),
    )
    .map_err(ioerr)?;
    z.start_file(SESSION_FILE, deflate).map_err(zerr)?;
    z.write_all(text.as_bytes()).map_err(ioerr)?;
    let copy =
        |name: &str, src: &Path, squeeze: bool, z: &mut zip::ZipWriter<_>| -> Result<(), String> {
            z.start_file(name, if squeeze { deflate } else { stored })
                .map_err(zerr)?;
            let mut f = std::fs::File::open(src).map_err(ioerr)?;
            std::io::copy(&mut f, z).map_err(ioerr)?;
            Ok(())
        };
    for (name, src, squeeze) in &entries {
        if cancelled() {
            drop(z);
            let _ = std::fs::remove_file(&part);
            return Err("Cancelled.".into());
        }
        copy(name, src, *squeeze, &mut z)?;
    }
    for (src, name) in &files {
        copy(name, src, true, &mut z)?;
    }
    z.finish().map_err(zerr)?.flush().map_err(ioerr)?;
    std::fs::rename(&part, &out).map_err(|e| format!("Could not write {}: {e}", out.display()))?;
    lap("zip written");
    drop(cleanup);
    step(50);
    let bytes = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
    Ok(Summary {
        bytes,
        source_bytes,
        files: entries.len() + files.len(),
        committed,
        bounced,
    })
}

/// Runs `f(0..n)` on up to `workers` threads, results in index order.
fn parallel<T: Send>(n: usize, workers: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let out: Vec<std::sync::Mutex<Option<T>>> =
        (0..n).map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|sc| {
        for _ in 0..workers.clamp(1, n.max(1)) {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= n {
                    break;
                }
                let v = f(i);
                *out[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(v);
            });
        }
    });
    out.into_iter()
        .map(|m| {
            m.into_inner()
                .unwrap_or_else(|e| e.into_inner())
                .expect("every index ran")
        })
        .collect()
}

/// How many renders run at once: the processor's cores, up to four, and
/// fewer for long sessions so their buffers (stereo float, the length of
/// the render) stay under about 2 GB together.
fn render_workers(renders: &[Render], rate: u32) -> usize {
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    let longest = renders
        .iter()
        .map(|r| (r.to - r.from).max(0.0))
        .fold(0.0, f64::max);
    // Interleaved while rendering, then split: about twice the stereo size.
    let bytes = longest * rate as f64 * 2.0 * 4.0 * 2.0;
    let by_memory = if bytes > 0.0 {
        (2.0e9 / bytes).floor() as usize
    } else {
        4
    };
    cores.min(4).min(by_memory).max(1)
}

/// Removes the working folder however the build ends.
struct Scope(PathBuf);
impl Drop for Scope {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn scopeguard(p: PathBuf) -> Scope {
    Scope(p)
}

fn archive_id() -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::time::SystemTime::now().hash(&mut h);
    std::process::id().hash(&mut h);
    let a = h.finish();
    a.hash(&mut h);
    format!("{a:016x}{:016x}", h.finish())
}

/// Starts writing an archive of the open session to `out`.
pub fn start(st: &mut State, opts: Options, out: PathBuf) {
    if st.export.job.is_some() {
        st.error(tr("An export is still running."));
        return;
    }
    let p = match plan(st, opts, out.clone()) {
        Ok(p) => p,
        Err(e) => {
            st.error(e);
            return;
        }
    };
    let total = p.renders.len() as u64 * 100 + p.media.len() as u64 * 20 + 50;
    crate::export::spawn_archive(st, total, out, move |done, cancel| build(p, done, cancel));
}

// ------------------------------------------------------------ opening

/// Unpacks an archive beside it (or, when that folder can't be written,
/// in AudiForm 2's own folder) and gives the session file to open.
pub fn unpack(path: &Path) -> Result<PathBuf, String> {
    let f =
        std::fs::File::open(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
    let mut z = zip::ZipArchive::new(f)
        .map_err(|e| format!("{} isn't an AudiForm archive ({e}).", path.display()))?;
    let manifest: serde_json::Value = {
        let mut s = String::new();
        z.by_name(MANIFEST)
            .map_err(|_| format!("{} isn't an AudiForm archive.", path.display()))?
            .read_to_string(&mut s)
            .map_err(|e| e.to_string())?;
        serde_json::from_str(&s).map_err(|e| e.to_string())?
    };
    if manifest["format"] != FORMAT {
        return Err(format!("{} isn't an AudiForm archive.", path.display()));
    }
    if manifest["version"].as_u64().unwrap_or(0) > 1 {
        return Err("This archive was made by a newer AudiForm 2: update to open it.".into());
    }
    let id = manifest["id"].as_str().unwrap_or("").to_string();
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "Archive".into());
    let homes = [
        path.parent().map(Path::to_path_buf).unwrap_or_default(),
        crate::state::data_dir().join("archives"),
    ];
    for home in homes {
        for n in 1..100 {
            let dir = home.join(if n == 1 {
                stem.clone()
            } else {
                format!("{stem} ({n})")
            });
            let mark = dir.join(MARK);
            if dir.exists() {
                // Unpacked before: open that (with any changes since).
                if std::fs::read_to_string(&mark).is_ok_and(|m| m.trim() == id)
                    && dir.join(SESSION_FILE).is_file()
                {
                    return Ok(dir.join(SESSION_FILE));
                }
                continue;
            }
            if std::fs::create_dir_all(&dir).is_err() {
                break;
            }
            extract(&mut z, &dir)?;
            let _ = std::fs::write(&mark, &id);
            return Ok(dir.join(SESSION_FILE));
        }
    }
    Err(format!(
        "Could not find a folder to unpack {} into.",
        path.display()
    ))
}

fn extract(z: &mut zip::ZipArchive<std::fs::File>, dir: &Path) -> Result<(), String> {
    for i in 0..z.len() {
        let mut e = z.by_index(i).map_err(|e| e.to_string())?;
        // Never outside the folder.
        let Some(rel) = e.enclosed_name() else {
            continue;
        };
        let to = dir.join(rel);
        if e.is_dir() {
            let _ = std::fs::create_dir_all(&to);
            continue;
        }
        if let Some(p) = to.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        if e.name() == SESSION_FILE {
            let mut s = String::new();
            e.read_to_string(&mut s).map_err(|e| e.to_string())?;
            // Paths that aren't media name the folder itself.
            let here = serde_json::to_string(&dir.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            let s = s.replace(HERE, here.trim_matches('"'));
            std::fs::write(&to, s).map_err(|e| e.to_string())?;
        } else {
            let mut f = std::fs::File::create(&to).map_err(|e| e.to_string())?;
            std::io::copy(&mut e, &mut f).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

// ------------------------------------------------------------ export

/// What File > Export Session Audio writes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioOptions {
    /// The recordings and imported files, as the files themselves.
    pub media: bool,
    /// Each track summed without its effects.
    pub dry: bool,
    /// Each track summed with its effects.
    pub wet: bool,
    /// Stems as 32-bit float WAV (else 24-bit FLAC, or float WAV for a
    /// stem that goes over full scale).
    pub float_wav: bool,
    /// Also a trimmed copy of the session in one small file to send
    /// (`.audarc`), with the archive options.
    pub archive: bool,
}

impl Default for AudioOptions {
    fn default() -> Self {
        AudioOptions {
            media: true,
            dry: false,
            wet: true,
            float_wav: false,
            archive: false,
        }
    }
}

impl AudioOptions {
    fn any(&self) -> bool {
        self.media || self.dry || self.wet || self.archive
    }
}

fn audio_prefs_path() -> PathBuf {
    crate::state::data_dir().join("export-session-audio.json")
}

/// The subfolders an export writes into.
pub const RECORDINGS_DIR: &str = "Recordings";
pub const DRY_DIR: &str = "Stems without effects";
pub const WET_DIR: &str = "Stems with effects";

/// Tracks that become stems: every audio or MIDI track with something on
/// it (muted ones too: each stem is the track alone).
pub fn stem_targets(s: &Session) -> Vec<TrackId> {
    s.tracks
        .iter()
        .filter(|t| t.kind != TrackKind::Bus && (!t.clips.is_empty() || !t.midi.is_empty()))
        .map(|t| t.id)
        .collect()
}

/// The session as track `id` alone plays: its clips (and notes through
/// its instrument), fader and pan with their automation, and, `wet`, its
/// effects and clip effects. Nothing else sounds, and the master's effects
/// and level are left out.
pub fn stem_session(s: &Session, id: TrackId, wet: bool) -> Session {
    let mut out = isolate(s, id);
    let Some(orig) = s.tracks.iter().find(|t| t.id == id) else {
        return out;
    };
    if let Some(t) = out.tracks.iter_mut().find(|t| t.id == id) {
        t.volume_db = orig.volume_db;
        t.pan = orig.pan;
        t.lanes = orig.lanes.clone();
        if !wet {
            t.chain.clear();
            t.rack = Default::default();
            t.lanes
                .retain(|l| !matches!(l.target, LaneTarget::Effect { .. }));
            for c in &mut t.clips {
                c.props.chain.clear();
            }
        }
    }
    out
}

struct Stem {
    file: PathBuf,
    wet: bool,
    render: Render,
}

enum Source {
    /// The file itself, copied.
    Copy(PathBuf),
    /// Audio with no file of its own (written out).
    Buffer(MediaId),
}

/// Everything an export needs, gathered on the UI thread.
pub struct AudioPlan {
    media: HashMap<MediaId, Arc<AudioBuffer>>,
    files: Vec<(Source, PathBuf)>,
    stems: Vec<Stem>,
    rate: u32,
    bits: u16,
    float_wav: bool,
}

/// What an export wrote.
#[derive(Debug, Default)]
pub struct AudioSummary {
    pub files: usize,
    pub dry: usize,
    pub wet: usize,
}

/// Plans an export of `session` into `folder` (each kind in its own
/// subfolder). `get` gives a media item's audio as loaded.
pub fn plan_audio(
    session: &Session,
    get: &dyn Fn(MediaId) -> Option<Arc<AudioBuffer>>,
    o: &AudioOptions,
    folder: &Path,
) -> Result<AudioPlan, String> {
    let mut media = HashMap::new();
    let mut files = Vec::new();
    if o.media {
        let mut used = HashSet::new();
        let dir = folder.join(RECORDINGS_DIR);
        for m in &session.media {
            if let Some(p) = m.path.as_ref().filter(|p| p.is_file()) {
                let ext = p
                    .extension()
                    .map(|e| e.to_string_lossy().to_string())
                    .unwrap_or_else(|| "wav".into());
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| m.name.clone());
                files.push((
                    Source::Copy(p.clone()),
                    dir.join(file_name(&name, &mut used, &ext)),
                ));
            } else if let Some(b) = get(m.id) {
                let ext = crate::new_dialogs::lossless_ext(&b);
                let name = format!("{}.{ext}", m.name);
                files.push((
                    Source::Buffer(m.id),
                    dir.join(file_name(&name, &mut used, ext)),
                ));
                media.insert(m.id, b);
            }
        }
    }
    let mut stems = Vec::new();
    if o.dry || o.wet {
        let targets = stem_targets(session);
        let mut missing = Vec::new();
        for id in used_spans(session).keys() {
            if media.contains_key(id) {
                continue;
            }
            match get(*id) {
                Some(b) => {
                    media.insert(*id, b);
                }
                None => missing.push(
                    session
                        .media(*id)
                        .map(|m| m.name.clone())
                        .unwrap_or_else(|| format!("media {id}")),
                ),
            }
        }
        if !missing.is_empty() {
            missing.sort();
            return Err(format!(
                "These files aren't loaded or can't be found, so the stems can't include them: {}",
                missing.join(", ")
            ));
        }
        let len = session.duration();
        for (wet, on, sub) in [(false, o.dry, DRY_DIR), (true, o.wet, WET_DIR)] {
            if !on {
                continue;
            }
            let mut used = HashSet::new();
            for (k, id) in targets.iter().enumerate() {
                let Some(t) = session.tracks.iter().find(|t| t.id == *id) else {
                    continue;
                };
                // A placeholder extension: the real one follows the audio.
                let name = file_name(&format!("{:02} {}.x", k + 1, t.name), &mut used, "x");
                let bed = crate::surround::bed_layout(session, *id, true);
                let mut alone = stem_session(session, *id, wet);
                alone.space = bed;
                stems.push(Stem {
                    file: folder.join(sub).join(name),
                    wet,
                    render: Render {
                        bed,
                        task: Task::Commit(*id),
                        session: alone,
                        from: 0.0,
                        // Effects ring out past the end.
                        to: len + if wet { TAIL } else { 0.0 },
                    },
                });
            }
        }
    }
    Ok(AudioPlan {
        media,
        files,
        stems,
        rate: session.rate,
        bits: session.bit_depth,
        float_wav: o.float_wav,
    })
}

/// How much work a plan is, for the progress bar.
fn audio_total(p: &AudioPlan) -> u64 {
    p.stems.len() as u64 * 100 + p.files.len() as u64 * 10
}

/// Writes what `p` plans.
pub fn build_audio(
    p: AudioPlan,
    done: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<AudioSummary, String> {
    let cancelled = || cancel.load(Ordering::Relaxed);
    let mut sum = AudioSummary::default();
    for (src, to) in &p.files {
        if cancelled() {
            return Err("Cancelled.".into());
        }
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d)
                .map_err(|e| format!("Could not make {}: {e}", d.display()))?;
        }
        match src {
            Source::Copy(from) => {
                std::fs::copy(from, to)
                    .map_err(|e| format!("Could not copy {}: {e}", from.display()))?;
            }
            Source::Buffer(m) => {
                let b = p.media.get(m).ok_or("Missing audio.")?;
                crate::new_dialogs::write_lossless(to, b, p.bits.min(24))
                    .map_err(|e| format!("Could not write {}: {e}", to.display()))?;
            }
        }
        sum.files += 1;
        done.fetch_add(10, Ordering::Relaxed);
    }
    let workers = {
        let rs: Vec<&Render> = p.stems.iter().map(|s| &s.render).collect();
        let longest = rs.iter().map(|r| r.to - r.from).fold(0.0, f64::max);
        let wide = (rs.iter().filter_map(|r| r.bed))
            .map(|l| af2_space::speakers(l).len())
            .fold(2, usize::max);
        let bytes = longest * p.rate as f64 * wide as f64 * 4.0 * 2.0;
        let by_memory = if bytes > 0.0 {
            (2.0e9 / bytes).floor() as usize
        } else {
            4
        };
        std::thread::available_parallelism()
            .map_or(2, |n| n.get())
            .min(4)
            .min(by_memory)
            .max(1)
    };
    let wrote = parallel(p.stems.len(), workers, |i| -> Result<bool, String> {
        if cancelled() {
            return Err("Cancelled.".into());
        }
        let s = &p.stems[i];
        let buf = render(&s.render, &p.media, p.rate, cancel).ok_or("Cancelled.")?;
        let ext = if p.float_wav || s.render.bed.is_some() {
            "wav"
        } else {
            crate::new_dialogs::lossless_ext(&buf)
        };
        let to = s.file.with_extension(ext);
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d)
                .map_err(|e| format!("Could not make {}: {e}", d.display()))?;
        }
        match s.render.bed {
            // A WAV says which speaker each channel is for.
            Some(l) => {
                let opts = af2_io::export::Options {
                    format: af2_io::export::SampleFormat::F32,
                    channel_mask: Some(af2_space::pan::channel_mask(l)),
                    ..Default::default()
                };
                af2_io::export::export_buffer(&to, &buf, &opts, &Default::default()).map(|_| ())
            }
            None => crate::new_dialogs::write_lossless(&to, &buf, 24),
        }
        .map_err(|e| format!("Could not write {}: {e}", to.display()))?;
        done.fetch_add(100, Ordering::Relaxed);
        Ok(s.wet)
    });
    for w in wrote {
        if w? {
            sum.wet += 1;
        } else {
            sum.dry += 1;
        }
    }
    Ok(sum)
}

/// An export running in the background.
pub struct AudioJob {
    rx: std::sync::mpsc::Receiver<Result<AudioSummary, String>>,
    done: Arc<AtomicU64>,
    total: u64,
    cancel: Arc<AtomicBool>,
    folder: PathBuf,
}

/// Starts exporting the session in front into `folder`.
pub fn start_audio(st: &mut State, o: &AudioOptions, folder: PathBuf) {
    if st.archive.job.is_some() {
        st.error(tr("An export of the session's audio is still running."));
        return;
    }
    crate::plugins::capture_all(st);
    let session = st.session.clone();
    let plan = {
        let st: &State = st;
        plan_audio(&session, &|m| st.media_buffer(m), o, &folder)
    };
    let p = match plan {
        Ok(p) => p,
        Err(e) => {
            st.error(e);
            return;
        }
    };
    let total = audio_total(&p).max(1);
    let done = Arc::new(AtomicU64::new(0));
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel();
    let (d, c) = (done.clone(), cancel.clone());
    std::thread::spawn(move || {
        af2_engine::denormal::flush_to_zero();
        let _ = tx.send(build_audio(p, &d, &c));
    });
    st.archive.job = Some(AudioJob {
        rx,
        done,
        total,
        cancel,
        folder,
    });
}

/// Picks up a finished export, and shows one running.
fn poll_audio(ctx: &egui::Context, st: &mut State) {
    let Some(job) = st.archive.job.as_ref() else {
        return;
    };
    match job.rx.try_recv() {
        Ok(r) => {
            let job = st.archive.job.take().expect("job");
            match r {
                Ok(s) => {
                    let mut parts = Vec::new();
                    let n = |k: usize, one: &str, many: &str| {
                        if k == 1 {
                            format!("1 {one}")
                        } else {
                            format!("{k} {many}")
                        }
                    };
                    if s.files > 0 {
                        parts.push(n(s.files, "file", "files"));
                    }
                    if s.dry > 0 {
                        parts.push(n(s.dry, "stem without effects", "stems without effects"));
                    }
                    if s.wet > 0 {
                        parts.push(n(s.wet, "stem with effects", "stems with effects"));
                    }
                    let what = if parts.is_empty() {
                        "nothing".to_string()
                    } else {
                        parts.join(", ")
                    };
                    let text = format!("Exported {what} to {}", job.folder.display());
                    st.toast_file(text, job.folder.clone());
                }
                Err(e) if e == "Cancelled." => st.toast(tr("Export cancelled.")),
                Err(e) => st.error(e),
            }
            return;
        }
        Err(std::sync::mpsc::TryRecvError::Empty) => {}
        Err(_) => {
            st.archive.job = None;
            st.error(tr("The export stopped unexpectedly."));
            return;
        }
    }
    let frac = job.done.load(Ordering::Relaxed) as f32 / job.total as f32;
    let mut cancel = false;
    crate::ui::popup(
        ctx,
        egui::Id::new("af2-export-session-audio-job"),
        "Exporting Session Audio",
    )
    .collapsible(false)
    .resizable(false)
    .show(ctx, |ui| {
        ui.add(egui::ProgressBar::new(frac.clamp(0.0, 1.0)).show_percentage());
        cancel = ui.button(tr("Cancel")).clicked();
    });
    if cancel {
        job.cancel.store(true, Ordering::Relaxed);
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
}

/// Where an export goes first: the session's folder, else where sessions
/// were last saved, else home.
fn default_folder(st: &State) -> PathBuf {
    st.session_path
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .or_else(|| st.prefs.session_folder.clone().filter(|f| f.is_dir()))
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| PathBuf::from("."))
}

// ------------------------------------------------------------ window

/// File > Export Session Audio (in place of Archive Session): the
/// recordings and imported files as they are, each track without effects,
/// each track with effects, and (as Archive Session made) a trimmed copy
/// of the session in one small file to send.
pub fn show(ctx: &egui::Context, st: &mut State) {
    poll_audio(ctx, st);
    if !st.archive.open {
        return;
    }
    let mut open = true;
    let mut go = false;
    let has_buses = st.session.tracks.iter().any(|t| t.kind == TrackKind::Bus);
    let renders = commit_targets(&st.session).len();
    let tracks = stem_targets(&st.session).len();
    let files = st.session.media.len();
    let mut o = st.archive.opts().clone();
    let mut a = st.archive.audio_opts().clone();
    let mut folder = st
        .archive
        .folder
        .clone()
        .unwrap_or_else(|| default_folder(st));
    let busy = st.archive.job.is_some();
    crate::ui::popup(ctx, egui::Id::new("af2-archive"), "Export Session Audio")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(440.0)
        .show(ctx, |ui| {
            ui.label(tr("Writes the session's audio out as files, each kind in its own folder."));
            ui.add_space(6.0);
            ui.checkbox(&mut a.media, format!("The recordings and imported files, as they are ({files})"))
                .on_hover_text(format!("Each file the session holds, copied as it is, into \"{RECORDINGS_DIR}\". Audio with no file yet is written as FLAC (or 32-bit float WAV when it goes over full scale)."));
            ui.checkbox(&mut a.dry, format!("Each track without effects ({tracks})"))
                .on_hover_text(format!("Each track alone, its clips with their fades, gain, fader and pan, but none of its effects, into \"{DRY_DIR}\". Every stem starts at the session start and runs its length, so they line up."));
            ui.checkbox(&mut a.wet, format!("Each track with effects ({tracks})"))
                .on_hover_text(format!("Each track alone through its own effects and clip effects, with its fader and pan, into \"{WET_DIR}\". Buses and the master's effects are left out. These run a few seconds past the end so effects ring out."));
            ui.add_enabled_ui(a.dry || a.wet, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(20.0);
                    ui.radio_value(&mut a.float_wav, false, tr("FLAC, 24-bit"));
                    ui.radio_value(&mut a.float_wav, true, tr("WAV, 32-bit float"));
                });
            });
            ui.checkbox(&mut a.archive, tr("A small one-file copy of the session to send (.audarc)"))
                .on_hover_text(tr("The session and the parts of its audio that clips play, in one small file that opens anywhere. Opening it unpacks it into a folder beside it."));
            if a.archive {
                ui.indent("af2-archive-opts", |ui| {
                    ui.checkbox(&mut o.trim, tr("Leave out audio no clip plays"))
                        .on_hover_text(tr("Only the parts of each file that clips play are kept, plus the handles below. Files nothing plays are left out."));
                    ui.add_enabled_ui(o.trim, |ui| {
                        ui.horizontal(|ui| {
                            ui.add_space(20.0);
                            ui.label(tr("Keep"));
                            ui.add(egui::DragValue::new(&mut o.handles).range(0.0..=30.0).speed(0.1).suffix(" s"));
                            ui.label(tr("either side, for later edits and fades"));
                        });
                        ui.horizontal(|ui| {
                            ui.add_space(20.0);
                            ui.checkbox(&mut o.drop_hidden, tr("Leave out parts of clips hidden under other clips"))
                                .on_hover_text(tr("Where a clip lies on top of another, the one under it plays nothing: that part is cut away (keeping the handles above), and clips covered whole are left out."));
                        });
                    });
                    ui.checkbox(&mut o.exact_float, tr("Keep 32-bit float audio exact (bigger)"))
                        .on_hover_text(tr("Audio stays bit for bit as FLAC when it came from 16- or 24-bit files. Float audio is stored as 24-bit FLAC unless this is on; audio that goes over full scale always stays float."));
                    ui.checkbox(&mut o.include_files, tr("Include SoundFonts and impulse responses"));
                    ui.checkbox(&mut o.commit, format!("Render track effects into the audio ({renders} tracks)"))
                        .on_hover_text(tr("Each track's effects, clip effects and MIDI instrument are rendered into its audio and taken off, so the session sounds the same where they aren't installed. Faders, pans, sends and buses stay live."));
                    ui.add_enabled_ui(o.commit, |ui| {
                        ui.horizontal(|ui| {
                            ui.add_space(20.0);
                            ui.checkbox(&mut o.keep_originals, tr("Keep the original tracks too, muted"));
                        });
                        ui.horizontal(|ui| {
                            ui.add_space(20.0);
                            ui.add_enabled(has_buses, egui::Checkbox::new(&mut o.bounce_buses, "Bounce each bus to a muted track after it"))
                                .on_hover_text(tr("What plays into each bus, through its effects, as a muted track with the bus's fader, pan and routing. Unmute it and mute the bus where the bus's effects aren't installed."));
                        });
                    });
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(tr("To:"));
                ui.label(folder.display().to_string());
                if ui.button(tr("Choose...")).clicked() {
                    if let Some(f) = crate::file_dialog::FileDialog::new()
                        .set_directory(&folder)
                        .pick_folder()
                    {
                        folder = f;
                    }
                }
            });
            ui.label(
                egui::RichText::new(tr("Files of the same name there are replaced."))
                    .small()
                    .color(crate::theme::c(st.theme.text_dim)),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                go = ui
                    .add_enabled(
                        a.any() && !busy,
                        egui::Button::new(egui::RichText::new(tr("Export")).strong()),
                    )
                    .on_disabled_hover_text(if busy {
                        "An export is still running"
                    } else {
                        "Choose something to export"
                    })
                    .clicked();
                if ui.button(tr("Cancel")).clicked() {
                    st.archive.open = false;
                }
            });
        });
    if *st.archive.opts() != o {
        *st.archive.opts() = o.clone();
        st.archive.save();
    }
    if *st.archive.audio_opts() != a {
        *st.archive.audio_opts() = a.clone();
        st.archive.save();
    }
    st.archive.folder = Some(folder.clone());
    if !open {
        st.archive.open = false;
    }
    if go {
        st.archive.open = false;
        if a.media || a.dry || a.wet {
            start_audio(st, &a, folder.clone());
        }
        if a.archive {
            let name = st
                .session_path
                .as_ref()
                .and_then(|p| p.file_stem())
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| st.session.name.clone());
            let name = af2_io::export::safe_file_name(&name);
            start(st, o, folder.join(format!("{name}.{EXT}")));
        }
    }
}

#[cfg(test)]
mod tests {
    /// Times archiving a real session: `AF2_ARCHIVE_SESSION=<file>
    /// AF2_TRACE=1 cargo test --release -p audiform2 -- --ignored
    /// archive_a_real_session --nocapture` (the archive goes to the temp
    /// folder; the session is only read).
    #[test]
    #[ignore]
    fn archive_a_real_session() {
        use std::time::Instant;
        crate::fx::register();
        let path =
            PathBuf::from(std::env::var("AF2_ARCHIVE_SESSION").expect("AF2_ARCHIVE_SESSION"));
        let t = Instant::now();
        let im =
            af2_interop::import_with(&path, af2_interop::sesx::Surrounds::Behind).expect("import");
        let s = im.session;
        eprintln!(
            "imported in {:.1} s: {} tracks, {} clips, {} media, {} Hz, {:.0} s long",
            t.elapsed().as_secs_f64(),
            s.tracks.len(),
            s.tracks.iter().map(|t| t.clips.len()).sum::<usize>(),
            s.media.len(),
            s.rate,
            s.duration()
        );
        let t = Instant::now();
        let used: Vec<MediaId> = used_spans(&s).keys().copied().collect();
        let bufs: HashMap<MediaId, Arc<AudioBuffer>> = parallel(used.len(), 8, |i| {
            let m = s.media(used[i])?;
            let b = af2_io::decode_file(m.path.as_ref()?).ok()?;
            Some((used[i], Arc::new(b)))
        })
        .into_iter()
        .flatten()
        .collect();
        let bytes: usize = bufs
            .values()
            .map(|b| b.frames() * b.num_channels() * 4)
            .sum();
        eprintln!(
            "decoded {} of {} used files in {:.1} s ({:.0} MB in memory)",
            bufs.len(),
            used.len(),
            t.elapsed().as_secs_f64(),
            bytes as f64 / 1e6
        );
        let out = std::env::temp_dir().join("af2-real-archive.audarc");
        let opts = Options::default();
        let t = Instant::now();
        let p = plan_with(s, None, &|m| bufs.get(&m).cloned(), opts, out.clone()).expect("plan");
        eprintln!(
            "planned in {:.1} s: {} renders",
            t.elapsed().as_secs_f64(),
            p.renders.len()
        );
        let t = Instant::now();
        let r = build(p, &AtomicU64::new(0), &AtomicBool::new(false)).expect("build");
        eprintln!(
            "built in {:.1} s: {:.0} MB from {:.0} MB, {} files, {} bounced",
            t.elapsed().as_secs_f64(),
            r.bytes as f64 / 1e6,
            r.source_bytes as f64 / 1e6,
            r.files,
            r.bounced
        );
        let _ = std::fs::remove_file(&out);
    }

    use super::*;
    use af2_core::session::Send;

    #[test]
    fn spans_get_handles_join_when_close_and_keep_whole_files_whole() {
        // Two takes far apart in a 100 s file: two parts with handles.
        assert_eq!(
            keep_spans(vec![(10.0, 20.0), (60.0, 65.0)], 2.0, 10.0, 100.0),
            vec![(8.0, 22.0), (58.0, 67.0)]
        );
        // Close together: one.
        assert_eq!(
            keep_spans(vec![(10.0, 20.0), (25.0, 30.0)], 1.0, 10.0, 100.0),
            vec![(9.0, 31.0)]
        );
        // Nearly all of it: the whole file.
        assert_eq!(
            keep_spans(vec![(0.5, 99.0)], 1.0, 10.0, 100.0),
            vec![(0.0, 100.0)]
        );
        // Handles stop at the file's ends.
        assert_eq!(
            keep_spans(vec![(0.0, 5.0)], 2.0, 10.0, 100.0),
            vec![(0.0, 7.0)]
        );
    }

    #[test]
    fn pcm_audio_is_recognised_so_it_stays_bit_exact() {
        let mut b = AudioBuffer::new(48_000, 1, 3);
        b.channels[0] = af2_core::Chan::from(vec![0.5, -1.0, 12345.0 / 32768.0]);
        assert_eq!(int_depth(&b), Some(16));
        b.channels[0][2] = 1234567.0 / 8_388_608.0;
        assert_eq!(int_depth(&b), Some(24));
        b.channels[0][2] = 0.1;
        assert_eq!(int_depth(&b), None);
        assert_eq!(storage(&b, false).2, "flac");
        assert_eq!(storage(&b, true).2, "wav");
        b.channels[0][2] = 1.5;
        assert_eq!(storage(&b, false).2, "wav", "overs stay float");
    }

    fn fx(e: &str) -> af2_core::session::EffectSlot {
        af2_core::session::EffectSlot {
            effect: e.into(),
            values: Vec::new(),
            bypass: false,
            position: None,
            sidechain: None,
            data: None,
            ext_id: None,
        }
    }

    fn session() -> (Session, TrackId, TrackId, TrackId, TrackId) {
        let mut s = Session::default();
        let a = s.add_track_of(TrackKind::Audio);
        let b = s.add_track_of(TrackKind::Audio);
        let other = s.add_track_of(TrackKind::Audio);
        let bus = s.add_track_of(TrackKind::Bus);
        let verb = s.add_track_of(TrackKind::Bus);
        // a and b play into the bus; a also sends to the reverb.
        s.track_mut(a).unwrap().output = Some(bus);
        s.track_mut(a).unwrap().sends.push(Send::new(verb));
        s.track_mut(b).unwrap().sends.push(Send::new(bus));
        s.track_mut(bus).unwrap().volume_db = -6.0;
        (s, a, b, other, bus)
    }

    #[test]
    fn a_bus_alone_hears_only_what_feeds_it() {
        let (s, a, b, other, bus) = session();
        let iso = isolate(&s, bus);
        let t = |id| iso.tracks.iter().find(|t| t.id == id).unwrap();
        assert!(t(other).mute, "unrelated tracks are muted");
        assert!(!t(a).mute && !t(b).mute);
        assert_eq!(t(a).output, Some(bus));
        assert!(!t(a).sends[0].enabled, "the reverb send is off");
        // b's own output goes nowhere; its send to the bus stays.
        let sink = t(b).output.expect("sink");
        assert!(t(sink).mute && t(sink).kind == TrackKind::Bus);
        assert!(t(b).sends[0].enabled);
        // The bus itself, before its fader, straight out.
        assert_eq!(t(bus).volume_db, 0.0);
        assert_eq!(t(bus).output, None);
        let verb = s
            .tracks
            .iter()
            .find(|t| t.name.starts_with("Bus 2"))
            .unwrap()
            .id;
        assert!(t(verb).mute);
    }

    #[test]
    fn what_gets_rendered_and_bounced() {
        let (mut s, a, b, _, bus) = session();
        assert!(
            commit_targets(&s).is_empty(),
            "no clips, no effects: nothing to render"
        );
        let m = {
            let id = s.alloc_id();
            s.media.push(MediaItem {
                id,
                name: "x".into(),
                path: None,
                duration: 10.0,
                rate: 48_000,
                channels: 2,
                ext_id: None,
            });
            id
        };
        s.add_clip(a, m, 0.0);
        s.add_clip(b, m, 0.0);
        s.track_mut(a).unwrap().chain.push(fx("amplify"));
        assert_eq!(commit_targets(&s), vec![a]);
        let buses = bounce_targets(&s);
        assert_eq!(buses.len(), 2);
        assert!(buses.contains(&bus));
    }

    fn pcm16(secs: f64, freq: f64, rate: u32) -> AudioBuffer {
        let n = (secs * rate as f64) as usize;
        let mut b = AudioBuffer::new(rate, 2, n);
        for c in 0..2 {
            for i in 0..n {
                let t = i as f64 / rate as f64;
                let v = 0.4 * (t * freq * std::f64::consts::TAU + c as f64).sin()
                    + 0.05 * ((i * 7919 + c * 13) % 97) as f64 / 97.0;
                b.channels[c][i] = ((v * 32768.0).round() / 32768.0) as f32;
            }
        }
        b
    }

    fn rms_db(a: &AudioBuffer) -> f64 {
        let n: usize = a.channels.iter().map(|c| c.frames()).sum();
        let e: f64 = a
            .channels
            .iter()
            .flatten()
            .map(|s| (*s as f64).powi(2))
            .sum();
        10.0 * (e / n.max(1) as f64).max(1e-30).log10()
    }

    #[test]
    fn clips_under_others_keep_only_what_is_heard_and_sound_the_same() {
        let rate = 48_000;
        let mut s = Session::new("Cover test", rate, 0);
        let m = s.alloc_id();
        s.media.push(MediaItem {
            id: m,
            name: "take".into(),
            path: None,
            duration: 30.0,
            rate,
            channels: 2,
            ext_id: None,
        });
        let buf = Arc::new(pcm16(30.0, 220.0, rate));
        let t = s.add_track_of(TrackKind::Audio);
        let set = |s: &mut Session, c, start: f64, off: f64, len: f64, fi: f64, fo: f64| {
            let (ti, ci) = s.find_clip(c).unwrap();
            let k = &mut s.tracks[ti].clips[ci];
            k.start = start;
            k.offset = off;
            k.length = len;
            k.fade_in = fi;
            k.fade_out = fo;
        };
        // A long take; a short clip buried under the punch-in; a
        // punch-in over the take's middle; a crossfaded tail over its end.
        let base = s.add_clip(t, m, 0.0).unwrap();
        set(&mut s, base, 0.0, 0.0, 20.0, 0.0, 0.5);
        let buried = s.add_clip(t, m, 0.0).unwrap();
        set(&mut s, buried, 8.0, 12.0, 2.0, 0.0, 0.0);
        let punch = s.add_clip(t, m, 0.0).unwrap();
        set(&mut s, punch, 5.0, 25.0, 8.0, 0.2, 0.2);
        let tail = s.add_clip(t, m, 0.0).unwrap();
        set(&mut s, tail, 19.5, 2.0, 5.0, 0.5, 0.0);
        let before = s.clone();
        let (gone, cut) = drop_hidden(&mut s, 0.5);
        assert_eq!((gone, cut), (1, 1));
        let clips = &s.tracks[0].clips;
        assert_eq!(
            clips.len(),
            4,
            "the take in two pieces, the punch-in, the tail"
        );
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        // The take's heard parts: up to the punch-in's fade end (5.2) and
        // from its fade start (12.8), each with half a second more.
        assert!(near(clips[0].start, 0.0) && near(clips[0].start + clips[0].length, 5.7));
        assert!(near(clips[1].start, 12.3) && near(clips[1].offset, 12.3));
        assert!(near(clips[1].start + clips[1].length, 20.0));
        assert!(near(clips[1].fade_out, 0.5) && near(clips[0].fade_out, 0.0));
        let bufs: HashMap<MediaId, Arc<AudioBuffer>> = [(m, buf)].into_iter().collect();
        let mix = |s: &Session| {
            af2_engine::render(
                af2_engine::mix_program(s, &|id| bufs.get(&id).cloned(), rate),
                rate,
                0.0,
                25.0,
            )
        };
        let (a, b) = (mix(&before), mix(&s));
        let mut diff = a.clone();
        for c in 0..2 {
            for (d, x) in diff.channels[c].iter_mut().zip(&b.channels[c]) {
                *d -= x;
            }
        }
        let (level, off) = (rms_db(&a), rms_db(&diff));
        eprintln!("cover: mix {level:.1} dB, difference {off:.1} dB");
        assert!(
            off < level - 100.0,
            "mix {level:.1} dB, difference {off:.1} dB"
        );
    }

    #[test]
    fn a_session_archives_small_and_reopens_the_same() {
        let rate = 48_000;
        let dir = std::env::temp_dir().join(format!("af2-archive-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Session::new("Archive test", rate, 0);
        let add = |s: &mut Session, name: &str, freq: f64| {
            let path = dir.join(format!("{name}.wav"));
            af2_io::write_wav(&path, &pcm16(30.0, freq, rate), af2_io::WavFormat::Pcm16).unwrap();
            let id = s.alloc_id();
            s.media.push(MediaItem {
                id,
                name: name.into(),
                path: Some(path),
                duration: 30.0,
                rate,
                channels: 2,
                ext_id: None,
            });
            id
        };
        let m1 = add(&mut s, "takes", 220.0);
        let m2 = add(&mut s, "keys", 330.0);
        let _unused = add(&mut s, "unused", 440.0);
        let a = s.add_track_of(TrackKind::Audio);
        let b = s.add_track_of(TrackKind::Audio);
        let bus = s.add_track_of(TrackKind::Bus);
        // Two takes far apart in one file; a clip of another through a
        // low-pass into the bus; the bus has an echo.
        let c1 = s.add_clip(a, m1, 0.0).unwrap();
        let c2 = s.add_clip(a, m1, 5.0).unwrap();
        for (c, off) in [(c1, 1.0), (c2, 20.0)] {
            let (ti, ci) = s.find_clip(c).unwrap();
            let clip = &mut s.tracks[ti].clips[ci];
            clip.offset = off;
            clip.length = 3.0;
        }
        let cb = s.add_clip(b, m2, 0.0).unwrap();
        let (ti, ci) = s.find_clip(cb).unwrap();
        s.tracks[ti].clips[ci].length = 6.0;
        let slot = fx;
        s.track_mut(b).unwrap().chain.push(slot("low-pass"));
        s.track_mut(b).unwrap().output = Some(bus);
        s.track_mut(bus).unwrap().chain.push(slot("echo"));
        s.track_mut(a).unwrap().sends.push(Send::new(bus));
        let file = dir.join("Archive test.audfrm");
        af2_interop::audfrm::save(&mut s, None, &file).unwrap();
        let im = af2_interop::import(&file).unwrap();
        let s = im.session;
        let bufs: HashMap<MediaId, Arc<AudioBuffer>> = s
            .media
            .iter()
            .map(|m| {
                (
                    m.id,
                    Arc::new(af2_io::decode_file(m.path.as_ref().unwrap()).unwrap()),
                )
            })
            .collect();
        let get = |m: MediaId| bufs.get(&m).cloned();
        let out = dir.join("Archive test.audarc");
        let opts = Options {
            handles: 1.0,
            commit: true,
            bounce_buses: true,
            ..Default::default()
        };
        let p = plan_with(s.clone(), im.base, &get, opts, out.clone()).unwrap();
        let sum = build(p, &AtomicU64::new(0), &AtomicBool::new(false)).unwrap();
        assert_eq!((sum.committed, sum.bounced), (1, 1));
        let source: u64 = ["takes", "keys", "unused"]
            .iter()
            .map(|n| {
                std::fs::metadata(dir.join(format!("{n}.wav")))
                    .unwrap()
                    .len()
            })
            .sum();
        assert!(sum.bytes * 3 < source, "{} bytes from {source}", sum.bytes);

        // Reopened from the archive.
        let session_file = unpack(&out).unwrap();
        assert_eq!(
            unpack(&out).unwrap(),
            session_file,
            "opening again reuses the folder"
        );
        let s2 = af2_interop::import(&session_file).unwrap().session;
        assert_eq!(
            s2.media.len(),
            4,
            "two parts of the takes, the render, the bounce: {:?}",
            s2.media.iter().map(|m| &m.name).collect::<Vec<_>>()
        );
        for m in &s2.media {
            assert!(m.path.as_ref().unwrap().is_file(), "{:?}", m.path);
        }
        let bufs2: HashMap<MediaId, Arc<AudioBuffer>> = s2
            .media
            .iter()
            .map(|m| {
                (
                    m.id,
                    Arc::new(af2_io::decode_file(m.path.as_ref().unwrap()).unwrap()),
                )
            })
            .collect();
        // The plain track's clips play exactly the same samples.
        let ta = s.tracks.iter().position(|t| t.id == a).unwrap();
        let t2 = &s2.tracks[ta];
        for (old, new) in s.tracks[ta].clips.iter().zip(&t2.clips) {
            let ob = &bufs[&old.media];
            let nb = &bufs2[&new.media];
            let (o0, n0) = (
                (old.offset * rate as f64).round() as usize,
                (new.offset * rate as f64).round() as usize,
            );
            let len = (old.length * rate as f64) as usize;
            assert!(nb.frames() < ob.frames(), "trimmed");
            for c in 0..2 {
                assert_eq!(
                    &ob.channels[c][o0..o0 + len],
                    &nb.channels[c][n0..n0 + len],
                    "bit for bit"
                );
            }
        }
        // The effect track is rendered and its effect gone; the bus stays,
        // with a muted bounce after it.
        let tb2 = s2
            .tracks
            .iter()
            .find(|t| t.name == s.tracks[ta + 1].name)
            .unwrap();
        assert!(tb2.chain.is_empty() && tb2.clips.len() == 1);
        let bi = s2
            .tracks
            .iter()
            .position(|t| t.kind == TrackKind::Bus)
            .unwrap();
        assert_eq!(s2.tracks[bi].chain.len(), 1);
        assert!(s2.tracks[bi + 1].name.ends_with("(bounce)") && s2.tracks[bi + 1].mute);

        // And the mix sounds the same.
        let end = s.duration() + 2.0;
        let mix = |s: &Session, b: &HashMap<MediaId, Arc<AudioBuffer>>| {
            af2_engine::render(
                af2_engine::mix_program(s, &|m| b.get(&m).cloned(), rate),
                rate,
                0.0,
                end,
            )
        };
        let (m1, m2) = (mix(&s, &bufs), mix(&s2, &bufs2));
        let mut diff = m1.clone();
        for c in 0..2 {
            for (d, x) in diff.channels[c].iter_mut().zip(&m2.channels[c]) {
                *d -= x;
            }
        }
        let (level, off) = (rms_db(&m1), rms_db(&diff));
        eprintln!(
            "archive {} bytes from {source}; mix {level:.1} dB, difference {off:.1} dB",
            sum.bytes
        );
        assert!(
            off < level - 60.0,
            "mix {level:.1} dB, difference {off:.1} dB"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod export_audio_tests {
    use super::*;

    fn buf(rate: u32, ch: usize, frames: usize) -> AudioBuffer {
        let mut b = AudioBuffer::new(rate, ch, frames);
        for (c, chan) in b.channels.iter_mut().enumerate() {
            for (i, s) in chan.iter_mut().enumerate() {
                *s = 0.3 * ((i as f32 * 0.02) + c as f32).sin();
            }
        }
        b
    }

    fn media(s: &mut Session, name: &str, b: &AudioBuffer) -> MediaId {
        let id = s.alloc_id();
        s.media.push(MediaItem {
            id,
            name: name.into(),
            path: None,
            duration: b.frames() as f64 / b.rate as f64,
            rate: b.rate,
            channels: b.num_channels() as u16,
            ext_id: None,
        });
        id
    }

    #[test]
    fn stems_dry_and_wet_and_the_recordings_are_written_whole() {
        crate::fx::register();
        let rate = 48_000;
        let mut s = Session::new("Stems", rate, 0);
        s.bit_depth = 24;
        let a = s.add_track_of(TrackKind::Audio);
        let b = s.add_track_of(TrackKind::Audio);
        let bus = s.add_track_of(TrackKind::Bus);
        s.track_mut(a).unwrap().name = "Host".into();
        s.track_mut(b).unwrap().name = "Guest".into();
        // The guest goes through a bus, and has an effect of its own.
        s.track_mut(b).unwrap().output = Some(bus);
        s.track_mut(b)
            .unwrap()
            .chain
            .push(crate::rack::new_slot("af.dynamics"));
        let mono = buf(rate, 1, 48_000);
        let stereo = buf(rate, 2, 24_000);
        let m1 = media(&mut s, "host take", &mono);
        let m2 = media(&mut s, "guest take", &stereo);
        s.add_clip(a, m1, 0.0);
        s.add_clip(b, m2, 1.0);
        // A muted track is still a stem.
        s.track_mut(a).unwrap().mute = true;
        let bufs: HashMap<MediaId, Arc<AudioBuffer>> =
            [(m1, Arc::new(mono)), (m2, Arc::new(stereo))].into();
        let dir = std::env::temp_dir()
            .join("af2-export-audio-tests")
            .join(crate::sessions::new_key().to_string());
        let o = AudioOptions {
            media: true,
            dry: true,
            wet: true,
            float_wav: false,
            archive: false,
        };
        assert_eq!(stem_targets(&s), vec![a, b], "no bus stems");
        let p = plan_audio(&s, &|m| bufs.get(&m).cloned(), &o, &dir).unwrap();
        let sum = build_audio(p, &AtomicU64::new(0), &AtomicBool::new(false)).unwrap();
        assert_eq!((sum.files, sum.dry, sum.wet), (2, 2, 2));
        // The recordings as they were.
        let rec = |n: &str| af2_io::decode_file(&dir.join(RECORDINGS_DIR).join(n)).unwrap();
        let h = rec("host take.flac");
        assert_eq!((h.frames(), h.num_channels()), (48_000, 1));
        let g = rec("guest take.flac");
        assert_eq!((g.frames(), g.num_channels()), (24_000, 2));
        // Stems: every one from the session start, the session's length
        // (wet ones ring on a few seconds), stereo.
        let len = (1.5 * rate as f64).round() as usize;
        let wet_len = ((1.5 + TAIL) * rate as f64).round() as usize;
        for (sub, n) in [(DRY_DIR, len), (WET_DIR, wet_len)] {
            for name in ["01 Host.flac", "02 Guest.flac"] {
                let f = dir.join(sub).join(name);
                let x = af2_io::decode_file(&f).unwrap_or_else(|e| panic!("{f:?}: {e}"));
                assert_eq!(x.num_channels(), 2, "{f:?}");
                assert!(
                    (x.frames() as i64 - n as i64).abs() <= 1,
                    "{f:?}: {} frames, wanted {n}",
                    x.frames()
                );
            }
        }
        // The host's stem has the host, where the take is, and nothing
        // after it; the guest's dry stem is silent before 1 s.
        let host = af2_io::decode_file(&dir.join(DRY_DIR).join("01 Host.flac")).unwrap();
        let peak = |b: &AudioBuffer, from: usize, to: usize| {
            b.channels
                .iter()
                .flat_map(|c| c[from..to.min(c.len())].iter())
                .fold(0.0f32, |m, s| m.max(s.abs()))
        };
        assert!(peak(&host, 0, 48_000) > 0.05);
        assert!(peak(&host, 48_100, len) < 1e-4);
        let guest = af2_io::decode_file(&dir.join(DRY_DIR).join("02 Guest.flac")).unwrap();
        assert!(peak(&guest, 0, 47_900) < 1e-4);
        assert!(peak(&guest, 48_000, len) > 0.05);
        // Without effects: the dry guest stem has no effect in it.
        let dry = stem_session(&s, b, false);
        let t = dry.tracks.iter().find(|t| t.id == b).unwrap();
        assert!(t.chain.is_empty());
        let wet = stem_session(&s, b, true);
        assert_eq!(
            wet.tracks.iter().find(|t| t.id == b).unwrap().chain.len(),
            1
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_what_is_asked_for_is_planned() {
        let mut s = Session::new("x", 48_000, 0);
        let a = s.add_track_of(TrackKind::Audio);
        let b = buf(48_000, 1, 480);
        let m = media(&mut s, "t", &b);
        s.add_clip(a, m, 0.0);
        let bufs: HashMap<MediaId, Arc<AudioBuffer>> = [(m, Arc::new(b))].into();
        let dir = std::env::temp_dir().join("af2-export-audio-plan");
        let only_dry = AudioOptions {
            media: false,
            dry: true,
            wet: false,
            ..Default::default()
        };
        let p = plan_audio(&s, &|m| bufs.get(&m).cloned(), &only_dry, &dir).unwrap();
        assert!(p.files.is_empty());
        assert_eq!(p.stems.len(), 1);
        assert!(!p.stems[0].wet);
        // Audio that isn't loaded: said, not left out silently.
        let none = plan_audio(&s, &|_| None, &only_dry, &dir);
        assert!(none.is_err());
    }
}
