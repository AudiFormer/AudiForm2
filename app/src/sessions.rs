// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Sessions and bringing files into them.
//!
//! * Several sessions open at once. The one in front is the one the
//!   Multitrack shows; the others are set aside with their unsaved
//!   changes, undo history and view, and listed in the Files panel.
//! * New (blank or from a template), Open (an open one is brought
//!   forward instead of opened twice), Open Recent (the last ten), Save,
//!   Save As, Save All, Close, Close All, Save as Session Template,
//!   Remove Unused Files, Collect Session Media, Session Properties.
//! * Autosave writes a recovery copy of every session with unsaved
//!   changes; saving or closing deletes it. A copy left by a run that did
//!   not end cleanly is offered at the next start. Each save first copies
//!   the previous file into a Backups folder beside it, keeping the newest
//!   few. A one-file session's backup is only its session part (a few KB):
//!   its audio is found again in the pack by CRC-32 and size, and audio a
//!   later save drops from the pack is kept in `Backups/<name> media/`
//!   while a kept backup still needs it (see [`back_up_pack`]). File >
//!   Restore From Backup opens one as a new unsaved session.
//! * Importing several files into the Multitrack: dropped on the lanes
//!   they go one per track, all from the drop time (the first on the
//!   track under the pointer, the rest on the audio tracks below it, then
//!   on new tracks named after the files). Holding Alt puts them one after
//!   another on one track. Insert Files as Tracks puts each on its own new
//!   track at the session start, named without a leading speaker number.
//! * Session Media: files imported into a saved session are copied into
//!   its media folder (or not, or after asking), so the folder holds the
//!   whole show.
//! * Session audio storage, per session: audio files in the session's
//!   folder (an `.audfrm` beside an `Audio` folder, as Audiform 1 keeps
//!   them), or everything in one file (an `.audpack`, see [`pack`]). A
//!   one-file session's audio is unpacked into a folder of its own under
//!   AudiForm 2's data folder while it is open (removed when it closes),
//!   so nothing appears beside the file. A session can switch either way;
//!   its audio moves at the next save.

#[path = "session_pack.rs"]
pub mod pack;

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use af2_core::{ClipId, History, MediaId, Session, TrackId, TrackKind};
use serde::{Deserialize, Serialize};

use crate::i18n::tr;
use crate::state::{data_dir, DocId, Mode, State, View};

/// How many sessions Open Recent lists.
pub const RECENT_MAX: usize = 10;
/// Folders dropped or imported are searched this deep.
pub const MAX_DEPTH: usize = 8;
/// At most this many files come in from one drop.
pub const MAX_FILES: usize = 5_000;
/// A recovery lock older than this belongs to a run that has ended.
pub const LOCK_STALE_SECS: i64 = 150;

/// What happens to audio imported into a saved session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MediaPolicy {
    /// Copy it into the session's media folder (the default).
    #[default]
    Copy,
    /// Ask each time.
    Ask,
    /// Leave it where it is.
    Leave,
}

/// Where a session keeps its audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Storage {
    /// Audio files in the session's folder (an `.audfrm`).
    Folder,
    /// Everything in one session file (an `.audpack`).
    OneFile,
}

impl Storage {
    /// The session file's extension.
    pub fn ext(self) -> &'static str {
        match self {
            Storage::Folder => "audfrm",
            Storage::OneFile => pack::EXT,
        }
    }

    /// How a session saved at `path` keeps its audio, when its file says.
    pub fn of_path(path: &Path) -> Option<Storage> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "audfrm" | "altaudio" => Some(Storage::Folder),
            e if e == pack::EXT => Some(Storage::OneFile),
            _ => None,
        }
    }
}

/// How new sessions save (Settings > Session Media, "New sessions save
/// as"): the format Save As starts with. Each session then keeps the way it
/// was saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum StoragePref {
    /// Audio in the session's folder (`.audfrm`). Older prefs files that
    /// said "not chosen yet" or "ask every time" load as this.
    #[default]
    #[serde(alias = "Unset", alias = "Ask")]
    Folder,
    /// Everything in one file (`.audpack`).
    OneFile,
}

impl StoragePref {
    /// The storage a new session gets: what it was set to itself (Session
    /// Properties), else this.
    pub fn for_new(self, chosen: Option<Storage>) -> Storage {
        chosen.unwrap_or(match self {
            StoragePref::Folder => Storage::Folder,
            StoragePref::OneFile => Storage::OneFile,
        })
    }
}

/// Where a session saved at `path` goes when it is to keep its audio as
/// `want`: the same name with the other extension, numbered when a
/// different file already has that name (switching never overwrites
/// another file). Other kinds of file (a model dump) stay as they are.
pub fn switched_path(path: &Path, want: Storage) -> PathBuf {
    match Storage::of_path(path) {
        Some(s) if s != want => {}
        _ => return path.to_path_buf(),
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "Session".into());
    let dir = path.parent().unwrap_or(Path::new("."));
    (1..10_000)
        .map(|n| {
            if n == 1 {
                dir.join(format!("{stem}.{}", want.ext()))
            } else {
                dir.join(format!("{stem} ({n}).{}", want.ext()))
            }
        })
        .find(|p| !p.exists())
        .unwrap_or_else(|| path.with_extension(want.ext()))
}

// ------------------------------------------------------- unpacked audio

/// Where one-file sessions are unpacked while they are open.
pub fn cache_root() -> PathBuf {
    data_dir().join("open-sessions")
}

/// Who an unpacked folder belongs to.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheOwner {
    pid: u32,
    pack: Option<PathBuf>,
}

const OWNER: &str = "owner.json";

fn write_owner(dir: &Path, pack: Option<&Path>) {
    let o = CacheOwner {
        pid: std::process::id(),
        pack: pack.map(Path::to_path_buf),
    };
    if let Ok(s) = serde_json::to_string_pretty(&o) {
        let _ = std::fs::write(dir.join(OWNER), s);
    }
}

/// A new, empty folder for a one-file session's audio.
pub fn new_cache(pack: Option<&Path>) -> Result<PathBuf, String> {
    let dir = cache_root().join(format!("{:016x}", new_key()));
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Could not make a folder for the session's audio: {e}"))?;
    write_owner(&dir, pack);
    Ok(dir)
}

/// Removes an unpacked folder (only ever one under [`cache_root`]).
pub fn drop_cache(dir: &Path) {
    let root = cache_root();
    if inside(dir, &root) && !same_path(dir, &root) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Removes unpacked folders left by runs that are over, except those a
/// recovery copy still needs.
pub fn sweep_caches(keep: &[Recoverable]) {
    sweep_caches_in(&cache_root(), keep);
}

fn sweep_caches_in(root: &Path, keep: &[Recoverable]) {
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let dir = e.path();
        if !dir.is_dir() {
            continue;
        }
        let owner: Option<CacheOwner> = std::fs::read_to_string(dir.join(OWNER))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok());
        if owner.as_ref().is_some_and(|o| lock_held(o.pid)) {
            continue;
        }
        let wanted = keep.iter().any(|r| {
            r.note
                .as_ref()
                .and_then(|n| n.cache.as_deref())
                .is_some_and(|c| same_path(c, &dir))
        });
        if !wanted && inside(&dir, root) {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

/// Removes this run's unpacked folders (a clean exit).
fn drop_own_caches() {
    let pid = std::process::id();
    for e in std::fs::read_dir(cache_root())
        .into_iter()
        .flatten()
        .flatten()
    {
        let dir = e.path();
        let mine = std::fs::read_to_string(dir.join(OWNER))
            .ok()
            .and_then(|s| serde_json::from_str::<CacheOwner>(&s).ok())
            .is_some_and(|o| o.pid == pid);
        if mine {
            drop_cache(&dir);
        }
    }
}

/// A media file's name inside an unpacked folder, with forward slashes.
fn member_name(p: &Path, cache: &Path) -> Option<String> {
    let rel = if cfg!(any(windows, target_os = "macos")) {
        let n = cache.components().count();
        if !inside(p, cache) {
            return None;
        }
        p.components().skip(n).collect::<PathBuf>()
    } else {
        p.strip_prefix(cache).ok()?.to_path_buf()
    };
    let s = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join("/");
    (!s.is_empty()).then_some(s)
}

// ------------------------------------------------------------------ names

/// A track name from a file name: no extension, and no leading speaker
/// number ("1-name.flac" becomes "name", "02 - Guest.wav" becomes
/// "Guest"). Only one to three digits count as a speaker number, so a
/// name that starts with a year ("2026-11-19 call") keeps it.
pub fn strip_speaker_number(file_name: &str) -> String {
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name);
    let digits = stem.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=3).contains(&digits) {
        let rest = &stem[digits..];
        let name = rest.trim_start_matches([' ', '-', '_', '.']);
        if name.len() < rest.len() && !name.trim().is_empty() {
            return name.to_string();
        }
    }
    stem.to_string()
}

/// Orders names the way people count: "2 guest" before "10 guest",
/// letters without regard to case.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (mut x, mut y) = (a.as_bytes(), b.as_bytes());
    loop {
        match (x.first(), y.first()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(p), Some(q)) if p.is_ascii_digit() && q.is_ascii_digit() => {
                let n = x.iter().take_while(|c| c.is_ascii_digit()).count();
                let m = y.iter().take_while(|c| c.is_ascii_digit()).count();
                let (dx, dy) = (&x[..n], &y[..m]);
                let tx = dx.iter().skip_while(|&&c| c == b'0').count();
                let ty = dy.iter().skip_while(|&&c| c == b'0').count();
                let o = tx
                    .cmp(&ty)
                    .then_with(|| dx[n - tx..].cmp(&dy[m - ty..]))
                    .then_with(|| n.cmp(&m));
                if o != Ordering::Equal {
                    return o;
                }
                x = &x[n..];
                y = &y[m..];
            }
            (Some(p), Some(q)) => {
                if p != q {
                    return p.cmp(q);
                }
                x = &x[1..];
                y = &y[1..];
            }
        }
    }
}

/// Two paths name the same file: without regard to case on Windows and
/// macOS, exactly elsewhere.
pub fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

/// `path` is inside `dir` (at any depth).
pub fn inside(path: &Path, dir: &Path) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        let p = PathBuf::from(path.to_string_lossy().to_lowercase());
        let d = PathBuf::from(dir.to_string_lossy().to_lowercase());
        p.starts_with(d)
    } else {
        path.starts_with(dir)
    }
}

// ----------------------------------------------------------------- layout

/// Where an imported file goes: an existing track (by index) or the k-th
/// new track added below the last.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Lane {
    Track(usize),
    New(usize),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub lane: Lane,
    pub start: f64,
}

/// Where files dropped on the Multitrack land.
///
/// `lengths` are the files' lengths in seconds, in order; `audio` says
/// for each track whether it takes audio clips; `target` is the track
/// under the pointer (None: below the last track); `at` is the drop time.
///
/// Without Alt: one per track, all from `at`. The first goes on the
/// target track, the rest on the audio tracks below it in order, then on
/// new tracks. With Alt: one after another on the target track from `at`.
/// A target that cannot take audio (a bus or MIDI track), or none, means
/// new tracks.
pub fn layout_drop(
    lengths: &[f64],
    audio: &[bool],
    target: Option<usize>,
    at: f64,
    alt: bool,
) -> Vec<Placement> {
    let at = at.max(0.0);
    let first = target.filter(|&i| audio.get(i).copied().unwrap_or(false));
    if alt {
        let lane = first.map_or(Lane::New(0), Lane::Track);
        let mut t = at;
        return lengths
            .iter()
            .map(|len| {
                let p = Placement { lane, start: t };
                t += len.max(0.0);
                p
            })
            .collect();
    }
    let mut lanes = Vec::new();
    if let Some(f) = first {
        lanes.push(Lane::Track(f));
        lanes.extend((f + 1..audio.len()).filter(|&i| audio[i]).map(Lane::Track));
    }
    let mut new = 0;
    (0..lengths.len())
        .map(|i| {
            let lane = lanes.get(i).copied().unwrap_or_else(|| {
                new += 1;
                Lane::New(new - 1)
            });
            Placement { lane, start: at }
        })
        .collect()
}

/// A drop with session files in it: they go first, one per track as
/// [`layout_drop`] lays files without Alt (a session's length is known
/// only once its mix is rendered), and the audio files follow from the
/// lane after them. Returns the sessions' lanes and the target for the
/// audio (None: new tracks after the sessions' own).
pub fn split_drop(
    sessions: usize,
    audio: &[bool],
    target: Option<usize>,
) -> (Vec<Lane>, Option<usize>) {
    let mut lanes: Vec<Lane> = layout_drop(&vec![0.0; sessions + 1], audio, target, 0.0, false)
        .into_iter()
        .map(|p| p.lane)
        .collect();
    let next = match lanes.pop() {
        Some(Lane::Track(i)) => Some(i),
        _ => None,
    };
    (lanes, next)
}

/// A new track's place among those of one drop. The drop's files come in
/// as they are read (a session once its mix is rendered), so the tracks
/// are not made in the order the boxes showed; [`State::settle_new_track`]
/// puts them in it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NewTrack {
    /// The session dropped on ([`Sessions::key`]).
    session: u64,
    drop: u64,
    /// Counted from the first box below the last track.
    pub n: usize,
}

impl NewTrack {
    /// The place `k` further down.
    pub fn plus(self, k: usize) -> NewTrack {
        NewTrack {
            n: self.n + k,
            ..self
        }
    }
}

/// Insert Files as Tracks: each on its own new track at the start.
pub fn layout_as_tracks(n: usize) -> Vec<Placement> {
    (0..n)
        .map(|k| Placement {
            lane: Lane::New(k),
            start: 0.0,
        })
        .collect()
}

/// Where MIDI files dropped on the Multitrack land, in beats: a place for
/// each part (track) of each file. `files` are their parts and lengths;
/// `midi` says for each track whether it takes MIDI clips.
///
/// Files of one part go as audio files do ([`layout_drop`]): the first on
/// the target when it is a MIDI track. A file of several parts always
/// gets a new track for each, all from the drop.
pub fn layout_midi(
    files: &[(usize, f64)],
    midi: &[bool],
    target: Option<usize>,
    at: f64,
    alt: bool,
) -> Vec<Vec<Placement>> {
    let ones: Vec<f64> = files.iter().filter(|f| f.0 == 1).map(|f| f.1).collect();
    let mut ones = layout_drop(&ones, midi, target, at, alt).into_iter();
    // New tracks are numbered in the files' order.
    let mut made = 0;
    let mut new = || {
        made += 1;
        made - 1
    };
    let mut seen: HashMap<usize, usize> = HashMap::new();
    files
        .iter()
        .map(|&(parts, _)| {
            if parts != 1 {
                return (0..parts)
                    .map(|_| Placement {
                        lane: Lane::New(new()),
                        start: at,
                    })
                    .collect();
            }
            let p = ones.next().expect("one for each file of one part");
            let lane = match p.lane {
                Lane::New(k) => Lane::New(*seen.entry(k).or_insert_with(&mut new)),
                lane => lane,
            };
            vec![Placement { lane, ..p }]
        })
        .collect()
}

/// The beat a MIDI clip dropped at `t` seconds starts on: they sit on
/// whole beats.
pub fn midi_beat(tempo: &af2_core::midi::Tempo, t: f64) -> f64 {
    tempo.beats(t.max(0.0)).round().max(0.0)
}

/// A drop close to the session start lands on it: within three times the
/// usual snap distance (`edge_px` pixels at `px_per_sec`).
pub fn snap_drop_start(t: f64, px_per_sec: f64, edge_px: f64) -> f64 {
    if t * px_per_sec <= 3.0 * edge_px {
        0.0
    } else {
        t
    }
}

/// Dropped or picked files by what they are.
#[derive(Debug, Default)]
pub struct Found {
    pub audio: Vec<PathBuf>,
    pub midi: Vec<PathBuf>,
    pub sessions: Vec<PathBuf>,
}

/// The audio, MIDI and session files among dropped or picked paths,
/// folders searched (up to [`MAX_DEPTH`] deep, at most [`MAX_FILES`] of a
/// kind), each folder's files in natural name order, duplicates left out.
pub fn expand_paths(paths: &[PathBuf]) -> Found {
    let mut found = Found::default();
    fn walk(p: &Path, depth: usize, found: &mut Found) {
        if found.audio.len() >= MAX_FILES || found.midi.len() >= MAX_FILES {
            return;
        }
        if p.is_dir() {
            if depth >= MAX_DEPTH {
                return;
            }
            let mut kids: Vec<PathBuf> = std::fs::read_dir(p)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .collect();
            kids.sort_by(|a, b| natural_cmp(&file_name(a), &file_name(b)));
            for k in kids {
                walk(&k, depth + 1, found);
            }
            return;
        }
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let list = if is_session_ext(&ext) {
            found.sessions.push(p.to_path_buf());
            return;
        } else if is_midi_ext(&ext) {
            &mut found.midi
        } else if af2_io::EXTENSIONS.contains(&ext.as_str()) {
            &mut found.audio
        } else {
            return;
        };
        if !list.iter().any(|a| same_path(a, p)) {
            list.push(p.to_path_buf());
        }
    }
    // Loose files in natural order (a file manager hands them over in the
    // order they were picked); folders keep their place after them.
    let mut loose: Vec<&PathBuf> = paths.iter().filter(|p| !p.is_dir()).collect();
    loose.sort_by(|a, b| natural_cmp(&file_name(a), &file_name(b)));
    for p in loose {
        walk(p, 0, &mut found);
    }
    for p in paths.iter().filter(|p| p.is_dir()) {
        walk(p, 0, &mut found);
    }
    found
}

/// Standard MIDI Files.
pub const MIDI_EXTENSIONS: &[&str] = &["mid", "midi", "smf"];

pub fn is_midi_ext(ext: &str) -> bool {
    MIDI_EXTENSIONS.iter().any(|e| ext.eq_ignore_ascii_case(e))
}

pub fn is_session_ext(ext: &str) -> bool {
    ext.eq_ignore_ascii_case("af2")
        || ext.eq_ignore_ascii_case("af27")
        || ext.eq_ignore_ascii_case(pack::EXT)
        || af2_interop::is_session_ext(ext)
}

/// Opens another app's or Audiform's session file. A 5.1 `.sesx` first
/// asks where its surround speakers were, so directions come across
/// right in 3D Space.
pub fn import_session(path: &Path) -> Result<af2_interop::Imported, String> {
    use af2_interop::sesx::Surrounds;
    // An OpenTimelineIO timeline: its notices in the interface's language.
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("otio"))
    {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("Could not open {}: {e}", path.display()))?;
        let (mut i, rep) =
            af2_interop::otio::import_report(&text, path.parent().unwrap_or(Path::new(".")))?;
        i.notices = otio_import_notices(&rep);
        return Ok(i);
    }
    let is_sesx = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("sesx"));
    let surround = is_sesx
        && std::fs::read(path)
            .map(|b| {
                af2_interop::sesx::is_surround(&af2_interop::sesx::decode(
                    &b[..b.len().min(16_384)],
                ))
            })
            .unwrap_or(false);
    let surrounds = if surround {
        let behind = crate::file_dialog::ask(
            "5.1 session",
            "Where were the surround speakers when this session was mixed?

Yes: behind me (the usual placement)
No: beside me",
            &["Behind Me", "Beside Me"],
            false,
            false,
        );
        if behind == crate::file_dialog::Reply::No {
            Surrounds::Sides
        } else {
            Surrounds::Behind
        }
    } else {
        Surrounds::Behind
    };
    af2_interop::import_with(path, surrounds)
}

/// What an `.otio` import left out, in the interface's language.
pub fn otio_import_notices(r: &af2_interop::otio::OtioImportReport) -> Vec<String> {
    let mut v = Vec::new();
    if r.no_audio_tracks {
        v.push(tr("The timeline has no audio tracks.").to_string());
    }
    if r.parts_left_out > 0 {
        v.push(tr!(
            "{0} parts of the timeline (nested sequences, generated clips or missing files) were left out.",
            r.parts_left_out
        ));
    }
    v
}

/// Why a session was not opened after [`convert_foreign`].
pub enum NotOpened {
    /// The user cancelled (nothing to report as an error).
    Cancelled,
    /// The copy of the original could not be made.
    Failed(String),
}

/// An AudiForm 1 or `.sesx` session's effects, before it opens: asks
/// whether to turn them into their closest AudiForm 2 effects. Yes: a copy
/// of the file as it is goes beside it first (`Show (original).sesx`),
/// then the effects AudiForm 2 cannot run are replaced. No: it opens as it
/// is, those effects silent but kept, so they save back unchanged. Cancel:
/// it is not opened. Returns the lines to tell the user.
///
/// Asked for a `.sesx` session with any effects (they are another
/// program's, some converted by estimate), and for an Audiform session
/// holding effects AudiForm 2 does not have. An Audiform session whose
/// effects all exist here (AudiForm 2's own saves among them) opens as
/// before.
pub fn convert_foreign(
    path: &Path,
    session: &mut af2_core::Session,
) -> Result<Vec<String>, NotOpened> {
    use af2_interop::closest;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let sesx = ext == "sesx";
    if !sesx && !matches!(ext.as_str(), "audfrm" | "altaudio" | "altemplate") {
        return Ok(Vec::new());
    }
    let census = closest::census(session);
    if census.silent.is_empty() && !(sesx && census.effects > 0) {
        return Ok(Vec::new());
    }
    let name = file_name(path);
    let backup = backup_path(path);
    let backup_name = file_name(&backup);
    // What will happen to each effect AudiForm 2 cannot run.
    let plan: Vec<String> = census
        .silent
        .iter()
        .map(
            |n| match closest::closest(n).and_then(|(id, _)| af2_fx::info(id)) {
                Some(i) => format!("{n} → {}", i.name),
                None => format!("{n} → (no close match; stays silent)"),
            },
        )
        .collect();
    let mut shown: Vec<String> = Vec::new();
    for p in &plan {
        if !shown.contains(p) {
            shown.push(p.clone());
        }
    }
    let more = shown.len().saturating_sub(8);
    shown.truncate(8);
    let mut list = shown
        .iter()
        .map(|l| format!("  • {l}"))
        .collect::<Vec<_>>()
        .join("\n");
    if more > 0 {
        list += &format!("\n  • …and {more} more");
    }
    let what = if sesx {
        "a .sesx session from another editor"
    } else {
        "an Audiform 1 session"
    };
    let body = if census.silent.is_empty() {
        format!(
            "All {} of its effects have been converted to AudiForm 2 effects (some settings are estimates).",
            census.effects
        )
    } else {
        format!(
            "{} of its {} effects have no AudiForm 2 version. Converted, each becomes the closest AudiForm 2 effect at its default settings:\n\n{list}",
            census.silent.len(),
            census.effects
        )
    };
    let text = format!(
        "“{name}” is {what}.\n\n{body}\n\nBefore anything changes, a copy of the original is kept as “{backup_name}”.\n\nConvert the effects? (Yes converts them; No opens it unchanged, those effects kept but silent.)"
    );
    let reply = crate::file_dialog::ask(
        "Convert Effects",
        &text,
        &["Convert and Open", "Open Unchanged", "Cancel"],
        true,
        false,
    );
    match reply {
        crate::file_dialog::Reply::Yes => {}
        crate::file_dialog::Reply::No => return Ok(Vec::new()),
        crate::file_dialog::Reply::Cancel => return Err(NotOpened::Cancelled),
    }
    std::fs::copy(path, &backup).map_err(|e| {
        NotOpened::Failed(format!(
            "Could not keep a copy of “{name}” as “{backup_name}”, so it was not opened: {e}"
        ))
    })?;
    let done = closest::convert(session);
    let mut notes = done.notices();
    notes.push(format!("The original is kept as “{backup_name}”."));
    Ok(notes)
}

/// Where the copy of `path` goes before its effects are converted:
/// `Show (original).sesx` beside it, numbered when that name is taken.
pub fn backup_path(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "session".into());
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let dir = path.parent().unwrap_or(Path::new("."));
    (1..)
        .map(|n| {
            let label = if n == 1 {
                "original".to_string()
            } else {
                format!("original {n}")
            };
            dir.join(format!("{stem} ({label}){ext}"))
        })
        .find(|p| !p.exists())
        .expect("a free name")
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

// ----------------------------------------------------------------- recent

/// Puts `p` at the top of the recent list, once, keeping [`RECENT_MAX`].
pub fn push_recent(list: &mut Vec<PathBuf>, p: &Path) {
    list.retain(|x| !same_path(x, p));
    list.insert(0, p.to_path_buf());
    list.truncate(RECENT_MAX);
}

fn recent_file() -> PathBuf {
    data_dir().join("recent-sessions.json")
}

pub fn load_recent() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_to_string(recent_file())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    v.truncate(RECENT_MAX);
    v
}

pub fn save_recent(list: &[PathBuf]) {
    let _ = std::fs::create_dir_all(data_dir());
    if let Ok(s) = serde_json::to_string_pretty(list) {
        let _ = std::fs::write(recent_file(), s);
    }
}

// ---------------------------------------------------------------- backups

/// Seconds since the epoch as "YYYY-MM-DD HH-MM-SS" (UTC), a form that
/// sorts in time order and is allowed in file names everywhere.
pub fn stamp(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil from days (Howard Hinnant's public-domain algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}-{:02}-{:02}",
        rem / 3600,
        (rem / 60) % 60,
        rem % 60
    )
}

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// The backup file name for a session called `stem` saved at `secs`.
pub fn backup_name(stem: &str, secs: i64) -> String {
    format!("{stem} {}.audfrm", stamp(secs))
}

/// The time stamp of a backup of `stem`, if `name` is one of ours.
pub fn backup_stamp<'a>(name: &'a str, stem: &str) -> Option<&'a str> {
    backup_stamp_ext(name, stem, "audfrm")
}

/// [`backup_stamp`] for backups ending `.{ext}`.
fn backup_stamp_ext<'a>(name: &'a str, stem: &str, ext: &str) -> Option<&'a str> {
    let s = name.strip_prefix(stem)?.strip_prefix(' ')?;
    let s = s.strip_suffix(ext)?.strip_suffix('.')?;
    let b = s.as_bytes();
    let ok = b.len() == 19
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 | 13 | 16 => *c == b'-',
            10 => *c == b' ',
            _ => c.is_ascii_digit(),
        });
    ok.then_some(s)
}

/// Which of `names` (a Backups folder) to delete to keep the newest
/// `keep` backups of `stem`. Files that are not our own backups of this
/// session are never chosen.
pub fn backups_to_prune(names: &[String], stem: &str, keep: usize) -> Vec<String> {
    backups_to_prune_ext(names, stem, keep, "audfrm")
}

fn backups_to_prune_ext(names: &[String], stem: &str, keep: usize, ext: &str) -> Vec<String> {
    let mut ours: Vec<(&str, &String)> = names
        .iter()
        .filter_map(|n| backup_stamp_ext(n, stem, ext).map(|s| (s, n)))
        .collect();
    ours.sort();
    let extra = ours.len().saturating_sub(keep.max(1));
    ours[..extra].iter().map(|(_, n)| (*n).clone()).collect()
}

/// Copies the session file as it is now into `Backups` beside it, then
/// prunes old backups. Nothing to do when the file does not exist yet.
pub fn back_up(file: &Path, keep: usize) -> Result<(), String> {
    if !file.is_file() {
        return Ok(());
    }
    let dir = backups_dir(file);
    let stem = session_stem(file);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::copy(file, dir.join(backup_name(&stem, backup_now()))).map_err(|e| e.to_string())?;
    for n in backups_to_prune(&dir_names(&dir), &stem, keep) {
        let _ = std::fs::remove_file(dir.join(n));
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// Tests set the time backups are named with, so saves a second
    /// apart need no waiting.
    static BACKUP_CLOCK: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
}

/// The time a backup is named with: now.
fn backup_now() -> i64 {
    #[cfg(test)]
    if let Some(t) = BACKUP_CLOCK.with(|c| c.get()) {
        return t;
    }
    now_secs()
}

/// The Backups folder beside a session file.
pub fn backups_dir(file: &Path) -> PathBuf {
    file.parent().unwrap_or(Path::new(".")).join("Backups")
}

fn session_stem(file: &Path) -> String {
    file.file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "Session".into())
}

fn dir_names(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect()
}

// ------------------------------------------------- one-file session backups

/// A one-file session's backup: `<name> <UTC time>.audpack-session`.
pub const PACK_BACKUP_EXT: &str = "audpack-session";
const PACK_BACKUP_FORMAT: &str = "audiform-pack-backup";

/// The backup name of a one-file session called `stem` saved at `secs`.
pub fn pack_backup_name(stem: &str, secs: i64) -> String {
    format!("{stem} {}.{PACK_BACKUP_EXT}", stamp(secs))
}

/// What a one-file session's backup holds: the pack's session part as it
/// was, and the entries of the audio it needs. An entry's CRC-32 and size
/// find the same audio in the pack at restore time (whatever its name
/// there), or, if a later save dropped or rewrote it, in the media store
/// beside the backups.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackBackup {
    pub format: String,
    pub version: u64,
    /// The pack's file name (in the folder above Backups).
    pub pack: String,
    pub saved: i64,
    /// The pack's `pack.json`.
    pub manifest: String,
    pub members: Vec<pack::Entry>,
    /// The pack's `session.audfrm`, as it was.
    pub session: String,
}

/// `Backups/<name> media/`: audio kept backups need that the pack no
/// longer has.
pub fn media_store(backups: &Path, stem: &str) -> PathBuf {
    backups.join(format!("{stem} media"))
}

/// A stored member's file: named by its audio, so two backups needing
/// the same audio share it.
fn store_name(e: &pack::Entry) -> String {
    let ext = Path::new(&e.name)
        .extension()
        .map(|x| format!(".{}", x.to_string_lossy()))
        .unwrap_or_default();
    format!("{:08x}-{}{ext}", e.crc32, e.size)
}

/// The one-file backups of `stem` in `backups` that are kept, read.
fn kept_pack_backups(backups: &Path, stem: &str) -> Vec<PackBackup> {
    dir_names(backups)
        .into_iter()
        .filter(|n| backup_stamp_ext(n, stem, PACK_BACKUP_EXT).is_some())
        .filter_map(|n| read_pack_backup(&backups.join(n)).ok())
        .collect()
}

pub fn read_pack_backup(path: &Path) -> Result<PackBackup, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let b: PackBackup = serde_json::from_str(&text)
        .map_err(|_| format!("{} isn't a session backup.", path.display()))?;
    if b.format != PACK_BACKUP_FORMAT {
        return Err(format!("{} isn't a session backup.", path.display()));
    }
    Ok(b)
}

/// The rest of a one-file session's backup, done as the new pack is
/// written (see [`back_up_pack`]).
pub struct PackBackupJob {
    backups: PathBuf,
    stem: String,
    /// The pack as it was, still in place until the new one replaces it.
    old: PathBuf,
    old_members: Vec<pack::Entry>,
    /// The audio the kept backups need.
    needed: Vec<pack::Entry>,
}

/// Before a one-file session at `file` is saved over: with `keep`, its
/// session part as it is now goes into `Backups` as a small file and the
/// oldest are pruned to `keep`. Either way (backups already made stay
/// usable when they are turned off) the job returned saves, just before
/// the new pack replaces the old, any audio a kept backup needs that the
/// new pack no longer has ([`PackBackupJob::keep_media`]). None when there
/// is nothing to do. Reads no audio.
pub fn back_up_pack(file: &Path, keep: Option<usize>) -> Result<Option<PackBackupJob>, String> {
    if !file.is_file() {
        return Ok(None);
    }
    let backups = backups_dir(file);
    let stem = session_stem(file);
    if keep.is_none() && !backups.is_dir() {
        return Ok(None);
    }
    let index = pack::read_index(file)?;
    if let Some(keep) = keep {
        let b = PackBackup {
            format: PACK_BACKUP_FORMAT.into(),
            version: 1,
            pack: file_name(file),
            saved: backup_now(),
            manifest: index.manifest.clone(),
            members: index.members.clone(),
            session: index.session.clone(),
        };
        let text = serde_json::to_string_pretty(&b).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&backups).map_err(|e| e.to_string())?;
        std::fs::write(backups.join(pack_backup_name(&stem, b.saved)), text)
            .map_err(|e| e.to_string())?;
        for n in backups_to_prune_ext(&dir_names(&backups), &stem, keep, PACK_BACKUP_EXT) {
            let _ = std::fs::remove_file(backups.join(n));
        }
    }
    let mut needed: Vec<pack::Entry> = Vec::new();
    for b in kept_pack_backups(&backups, &stem) {
        for e in b.members {
            if !needed.iter().any(|n| n.same_audio(&e)) {
                needed.push(e);
            }
        }
    }
    if needed.is_empty() {
        return Ok(None);
    }
    Ok(Some(PackBackupJob {
        backups,
        stem,
        old: file.to_path_buf(),
        old_members: index.members,
        needed,
    }))
}

impl PackBackupJob {
    /// With the new pack written (`new_pack`, not yet in place): audio
    /// the kept backups need that it lacks is copied out of the old pack
    /// into the media store. Only that audio is read.
    pub fn keep_media(&self, new_pack: &Path) -> Result<(), String> {
        let new = pack::read_index(new_pack)?.members;
        let store = media_store(&self.backups, &self.stem);
        let mut failed = Vec::new();
        for e in &self.needed {
            if new.iter().any(|n| n.same_audio(e)) {
                continue;
            }
            let to = store.join(store_name(e));
            if to.is_file() {
                continue;
            }
            if let Some(src) = self.old_members.iter().find(|o| o.same_audio(e)) {
                if let Err(x) = pack::extract(&self.old, &src.name, &to) {
                    failed.push(x);
                }
            }
        }
        if failed.is_empty() {
            Ok(())
        } else {
            Err(failed.join("; "))
        }
    }
}

/// After a one-file session is saved: the media store keeps only audio a
/// kept backup needs that the pack no longer has, and goes when empty.
pub fn prune_media_store(file: &Path) {
    let backups = backups_dir(file);
    let stem = session_stem(file);
    let store = media_store(&backups, &stem);
    if !store.is_dir() {
        return;
    }
    // Unreadable: keep everything rather than guess.
    let Ok(current) = pack::read_index(file).map(|i| i.members) else {
        return;
    };
    let wanted: std::collections::HashSet<String> = kept_pack_backups(&backups, &stem)
        .into_iter()
        .flat_map(|b| b.members)
        .filter(|e| !current.iter().any(|c| c.same_audio(e)))
        .map(|e| store_name(&e))
        .collect();
    for n in dir_names(&store) {
        if !wanted.contains(&n) {
            let _ = std::fs::remove_file(store.join(n));
        }
    }
    let _ = std::fs::remove_dir(&store);
}

/// A backup of the session in front, as Restore From Backup lists it.
#[derive(Debug, Clone)]
pub struct BackupEntry {
    pub path: PathBuf,
    /// When the session was saved over (UTC, "YYYY-MM-DD HH-MM-SS").
    pub stamp: String,
    pub size: u64,
    /// A one-file session's backup (its session part).
    pub pack: bool,
}

/// The backups of the session saved at `file`, newest first: copies of
/// the file as it was and, for a one-file session, its session parts.
pub fn list_backups(file: &Path) -> Vec<BackupEntry> {
    let dir = backups_dir(file);
    let stem = session_stem(file);
    let mut v: Vec<BackupEntry> = dir_names(&dir)
        .into_iter()
        .filter_map(|n| {
            let (st, pack) = match backup_stamp_ext(&n, &stem, PACK_BACKUP_EXT) {
                Some(s) => (s.to_string(), true),
                None => (backup_stamp(&n, &stem)?.to_string(), false),
            };
            let path = dir.join(&n);
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            Some(BackupEntry {
                path,
                stamp: st,
                size,
                pack,
            })
        })
        .collect();
    v.sort_by(|a, b| b.stamp.cmp(&a.stamp));
    v
}

/// "2026-11-19 14-03-22" as "2026-11-19 14:03:22".
pub fn stamp_shown(s: &str) -> String {
    match s.split_once(' ') {
        Some((d, t)) => format!("{d} {}", t.replace('-', ":")),
        None => s.to_string(),
    }
}

/// A file size as "812 bytes", "14.2 KB", "3.1 MB".
pub fn size_shown(n: u64) -> String {
    let f = n as f64;
    if n < 1024 {
        format!("{n} bytes")
    } else if f < 1024.0 * 1024.0 {
        format!("{:.1} KB", f / 1024.0)
    } else if f < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", f / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", f / (1024.0 * 1024.0 * 1024.0))
    }
}

/// A one-file backup's audio, gathered into a new unpacked folder from
/// the pack beside its Backups folder (by CRC-32 and size) or the media
/// store. Returns the session document, the folder and how many files
/// could not be found.
fn unpack_pack_backup(backup: &Path) -> Result<(String, PathBuf, usize), String> {
    let b = read_pack_backup(backup)?;
    let backups = backup.parent().unwrap_or(Path::new("."));
    let home = backups.parent().unwrap_or(Path::new("."));
    let pack_file = home.join(&b.pack);
    let current = pack::read_index(&pack_file)
        .map(|i| i.members)
        .unwrap_or_default();
    let stem = session_stem(Path::new(&b.pack));
    let store = media_store(backups, &stem);
    let cache = new_cache(None)?;
    let mut missing = 0;
    for e in &b.members {
        if !pack::safe_name(&e.name) {
            missing += 1;
            continue;
        }
        let to = cache.join(&e.name);
        let in_pack = current
            .iter()
            .find(|c| c.name == e.name && c.same_audio(e))
            .or_else(|| current.iter().find(|c| c.same_audio(e)));
        let mut got = in_pack.is_some_and(|c| pack::extract(&pack_file, &c.name, &to).is_ok());
        if !got {
            let s = store.join(store_name(e));
            got = s.is_file()
                && to
                    .parent()
                    .is_some_and(|p| std::fs::create_dir_all(p).is_ok())
                && std::fs::copy(&s, &to).is_ok();
        }
        if !got {
            missing += 1;
        }
    }
    Ok((b.session, cache, missing))
}

// ------------------------------------------------------------ media copies

/// "voice.wav" numbered: "voice (2).wav".
pub fn numbered(name: &str, n: usize) -> String {
    let p = Path::new(name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    match p.extension().and_then(|e| e.to_str()) {
        Some(ext) => format!("{stem} ({n}).{ext}"),
        None => format!("{stem} ({n})"),
    }
}

/// The same file, as far as a copy goes: the same size, and the same
/// first and last 64 KB.
pub fn same_contents(a: &Path, b: &Path) -> bool {
    const SPAN: u64 = 64 * 1024;
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    if ma.len() != mb.len() {
        return false;
    }
    let read = |p: &Path, from: u64| -> Option<Vec<u8>> {
        let mut f = std::fs::File::open(p).ok()?;
        f.seek(SeekFrom::Start(from)).ok()?;
        let mut v = Vec::new();
        f.take(SPAN).read_to_end(&mut v).ok()?;
        Some(v)
    };
    let tail = ma.len().saturating_sub(SPAN);
    read(a, 0).is_some() && read(a, 0) == read(b, 0) && read(a, tail) == read(b, tail)
}

/// Copies `src` into `folder`, or finds the copy made before. A different
/// file with the same name gets a numbered name. The copy is written under
/// a temporary name first, so one cut short never looks finished.
pub fn copy_in(src: &Path, folder: &Path) -> Result<PathBuf, String> {
    let name = src
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| format!("{} is not a file.", src.display()))?;
    std::fs::create_dir_all(folder)
        .map_err(|e| format!("Could not make {}: {e}", folder.display()))?;
    for n in 1..10_000 {
        let dest = folder.join(if n == 1 {
            name.clone()
        } else {
            numbered(&name, n)
        });
        if same_path(&dest, src) {
            return Ok(dest);
        }
        if dest.exists() {
            if same_contents(src, &dest) {
                return Ok(dest);
            }
            continue;
        }
        let part = folder.join(format!(
            "{}.part",
            dest.file_name().unwrap().to_string_lossy()
        ));
        std::fs::copy(src, &part).map_err(|e| {
            let _ = std::fs::remove_file(&part);
            format!("Could not copy {}: {e}", src.display())
        })?;
        std::fs::rename(&part, &dest)
            .map_err(|e| format!("Could not copy {}: {e}", src.display()))?;
        return Ok(dest);
    }
    Err(format!("Could not find a free name for {name}."))
}

/// Where imports into a saved session are copied: the session's folder
/// and its media subfolder.
#[derive(Debug, Clone)]
pub struct CopyTo {
    pub session_dir: PathBuf,
    pub media_dir: PathBuf,
}

impl CopyTo {
    /// The file to open: `src` itself when it is already in the session
    /// folder, else its copy in the media folder.
    pub fn place(&self, src: &Path) -> Result<PathBuf, String> {
        if inside(src, &self.session_dir) {
            Ok(src.to_path_buf())
        } else {
            copy_in(src, &self.media_dir)
        }
    }
}

// ---------------------------------------------------------- open sessions

/// A session set aside: everything the Multitrack keeps for the session
/// in front, so it comes back exactly as it was left.
pub struct Parked {
    pub session: Session,
    pub history: History<Session>,
    pub path: Option<PathBuf>,
    /// The file it was opened from (a .sesx keeps no path to save to).
    pub source: Option<PathBuf>,
    pub dirty: bool,
    pub view: View,
    pub sel: Option<(f64, f64)>,
    pub cursor: f64,
    pub selected_clip: Option<ClipId>,
    pub selected_track: Option<TrackId>,
    pub media_docs: HashMap<MediaId, DocId>,
    pub base: Option<serde_json::Value>,
    pub key: u64,
    /// A one-file session's unpacked audio.
    pub cache: Option<PathBuf>,
    /// How it is to keep its audio from its next save, when set.
    pub storage: Option<Storage>,
}

/// Files dropped from the file manager this frame, for the Multitrack to
/// take if they landed on its lanes.
pub struct OsDrop {
    pub paths: Vec<PathBuf>,
    /// The pointer when they were dropped (egui points), if known.
    pub pos: Option<egui::Pos2>,
    pub alt: bool,
}

/// How a batch of imported files is laid out once they have all loaded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Layout {
    Drop {
        track: Option<TrackId>,
        at: f64,
        alt: bool,
    },
    AsTracks,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Slot {
    Pending,
    Ready(DocId),
    Failed,
}

/// A MIDI file read for an import.
pub struct MidiFile {
    /// Its file name without the extension.
    pub name: String,
    pub smf: af2_interop::smf::SmfImport,
}

/// Whose tempo an import's MIDI plays at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TempoPick {
    /// A file's differs from the session's: the user is being asked.
    Ask,
    Session,
    /// The first file's that differs.
    File,
}

/// Files coming into the session together, placed in one step when the
/// last of them has loaded (and the tempo is settled).
pub struct ImportBatch {
    pub id: u64,
    /// The session they come into ([`Sessions::key`]), in front or not.
    pub session: u64,
    pub layout: Layout,
    pub slots: Vec<Slot>,
    /// Where its new tracks come among its drop's, when the drop brings
    /// more than this batch.
    pub order: Option<NewTrack>,
    pub midi: Vec<MidiFile>,
    pub tempo: TempoPick,
}

/// A recovery copy left by a run that did not end cleanly.
#[derive(Debug, Clone)]
pub struct Recoverable {
    pub file: PathBuf,
    pub note: Option<AutosaveNote>,
}

/// What sits beside each recovery copy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutosaveNote {
    pub key: u64,
    pub name: String,
    /// The session's own file, if it had one.
    pub path: Option<PathBuf>,
    pub pid: u32,
    /// A one-file session's unpacked audio, which the copy points into.
    #[serde(default)]
    pub cache: Option<PathBuf>,
}

/// The Session Properties window's working copy.
#[derive(Debug, Clone)]
pub struct PropsDraft {
    pub name: String,
    pub rate: u32,
}

/// Everything about the open sessions beyond the one in front.
pub struct Sessions {
    pub parked: Vec<Parked>,
    /// The front session's recovery-copy key.
    pub key: u64,
    /// Sessions (by key) 3D Space was offered in: once each.
    pub offered_3d: std::collections::HashSet<u64>,
    pub source: Option<PathBuf>,
    pub recent: Vec<PathBuf>,
    pub batches: Vec<ImportBatch>,
    pub next_batch: u64,
    /// New tracks made by the latest drops, to keep each drop's in order.
    pub dropped_tracks: Vec<(NewTrack, TrackId)>,
    pub os_drop: Option<OsDrop>,
    /// Lengths and waveforms of files being dragged in, for the boxes
    /// showing where they will land.
    pub drag_peek: crate::drag_peek::DragPeek,
    /// Where the Multitrack was drawn last frame (for files dropped on it
    /// outside its lanes).
    pub mt_area: Option<egui::Rect>,
    pub props: Option<PropsDraft>,
    pub recovery: Vec<Recoverable>,
    pub last_lock: Option<Instant>,
    /// The session in front was made with New Session (or brought back
    /// from the list), so it is listed in Files even while empty.
    pub made: bool,
    /// The front session's unpacked audio, when it keeps it in one file.
    pub cache: Option<PathBuf>,
    /// How the front session is to keep its audio from its next save
    /// (None: as its file does, or, never saved, as the setting says).
    pub storage: Option<Storage>,
    /// Session Properties' storage choice while it is open.
    pub props_storage: Option<Storage>,
    /// File > Restore From Backup's list, while it is open: the session
    /// file it is for, and its backups.
    pub restore: Option<(PathBuf, Vec<BackupEntry>)>,
}

impl Default for Sessions {
    fn default() -> Self {
        Sessions {
            parked: Vec::new(),
            key: new_key(),
            offered_3d: Default::default(),
            source: None,
            recent: Vec::new(),
            batches: Vec::new(),
            next_batch: 1,
            dropped_tracks: Vec::new(),
            os_drop: None,
            drag_peek: Default::default(),
            mt_area: None,
            props: None,
            recovery: Vec::new(),
            last_lock: None,
            made: false,
            cache: None,
            storage: None,
            props_storage: None,
            restore: None,
        }
    }
}

impl Sessions {
    pub fn load() -> Sessions {
        let recovery = find_recoverable();
        sweep_caches(&recovery);
        crate::ai_results::tidy();
        Sessions {
            recent: load_recent(),
            recovery,
            ..Default::default()
        }
    }
}

pub fn new_key() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut z = t
        ^ N.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed)
        ^ u64::from(std::process::id()) << 40;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

// --------------------------------------------------------------- recovery

fn autosave_dir() -> PathBuf {
    data_dir().join("autosave")
}

fn lock_file(pid: u32) -> PathBuf {
    autosave_dir().join(format!("running-{pid}.lock"))
}

/// A lock touched at `touched` is still held at `now`.
pub fn lock_fresh(touched: i64, now: i64) -> bool {
    now - touched < LOCK_STALE_SECS
}

/// Marks this run as alive, so another copy of the app does not offer to
/// recover what it is still working on.
pub fn touch_lock() {
    let _ = std::fs::create_dir_all(autosave_dir());
    let _ = std::fs::write(lock_file(std::process::id()), now_secs().to_string());
}

pub fn lock_held(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    std::fs::read_to_string(lock_file(pid))
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .is_some_and(|t| lock_fresh(t, now_secs()))
}

/// Recovery copies whose run is over.
pub fn find_recoverable() -> Vec<Recoverable> {
    let dir = autosave_dir();
    let mut out = Vec::new();
    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("audfrm") {
            continue;
        }
        let note: Option<AutosaveNote> = std::fs::read_to_string(p.with_extension("json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok());
        match &note {
            Some(n) if lock_held(n.pid) => continue,
            // The single copy earlier versions kept.
            None if p.file_stem().and_then(|s| s.to_str()) != Some("autosave") => continue,
            _ => {}
        }
        out.push(Recoverable { file: p, note });
    }
    out
}

fn autosave_file(key: u64) -> PathBuf {
    autosave_dir().join(format!("{key:016x}.audfrm"))
}

pub fn delete_autosave(key: u64) {
    let f = autosave_file(key);
    let _ = std::fs::remove_file(&f);
    let _ = std::fs::remove_file(f.with_extension("json"));
}

fn write_autosave(
    key: u64,
    session: &mut Session,
    base: Option<&serde_json::Value>,
    path: Option<&Path>,
    cache: Option<&Path>,
) {
    let f = autosave_file(key);
    let _ = std::fs::create_dir_all(autosave_dir());
    // Relative media paths are kept as they are from the session's own
    // file, not from the recovery folder.
    let home = path.and_then(Path::parent);
    if af2_interop::audfrm::save_relative_to(session, base, &f, home).is_ok() {
        let note = AutosaveNote {
            key,
            name: session.name.clone(),
            path: path.map(Path::to_path_buf),
            pid: std::process::id(),
            cache: cache.map(Path::to_path_buf),
        };
        if let Ok(s) = serde_json::to_string_pretty(&note) {
            let _ = std::fs::write(f.with_extension("json"), s);
        }
    }
}

/// Removes this run's recovery copies and lock (a clean exit).
pub fn clean_exit() {
    let pid = std::process::id();
    for e in std::fs::read_dir(autosave_dir())
        .into_iter()
        .flatten()
        .flatten()
    {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let mine = std::fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str::<AutosaveNote>(&s).ok())
            .is_some_and(|n| n.pid == pid);
        if mine {
            let _ = std::fs::remove_file(p.with_extension("audfrm"));
            let _ = std::fs::remove_file(&p);
        }
    }
    let _ = std::fs::remove_file(lock_file(pid));
    drop_own_caches();
}

// ---------------------------------------------------------------- dialogs

pub enum Answer {
    Save,
    Discard,
    Cancel,
}

pub fn ask_save(what: &str) -> Answer {
    use crate::file_dialog::{ask, Reply};
    let text = format!("Save changes to {what}?");
    match ask(
        "AudiForm 2",
        &text,
        &["Save", "Don't Save", "Cancel"],
        true,
        true,
    ) {
        Reply::Yes => Answer::Save,
        Reply::No => Answer::Discard,
        Reply::Cancel => Answer::Cancel,
    }
}

fn ask_yes_no(text: &str) -> bool {
    crate::file_dialog::ask("AudiForm 2", text, &[], false, false) == crate::file_dialog::Reply::Yes
}

pub fn templates_dir() -> PathBuf {
    data_dir().join("templates")
}

pub fn list_templates() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(templates_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("audfrm"))
        .collect();
    v.sort_by(|a, b| natural_cmp(&file_name(a), &file_name(b)));
    v
}

/// Shows a file in the system file manager.
/// Opens a folder in the file manager.
pub fn reveal_dir(dir: &Path) {
    #[cfg(windows)]
    let cmd = "explorer";
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = "xdg-open";
    let _ = std::process::Command::new(cmd).arg(dir).spawn();
}

pub fn reveal(path: &Path) {
    #[cfg(windows)]
    {
        // Explorer takes `/select,"path"` as one raw argument: quoted
        // whole (as a path with spaces would be), it opens Documents
        // instead. A file that is gone: its folder.
        use std::os::windows::process::CommandExt;
        let win = path.to_string_lossy().replace('/', "\\");
        let mut c = std::process::Command::new("explorer");
        if path.exists() {
            c.raw_arg(format!("/select,\"{win}\""));
        } else if let Some(dir) = path.parent().filter(|d| d.exists()) {
            c.arg(dir);
        } else {
            return;
        }
        let _ = c.spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = path.parent().unwrap_or(path);
        let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
    }
}

// ---------------------------------------------------------- the app's side

impl State {
    /// A new blank session in the theme's track colours.
    pub fn blank_session(&self) -> Session {
        let mut s = Session::default();
        let n = self.theme.track_colors.len().max(1);
        for (i, t) in s.tracks.iter_mut().enumerate() {
            if let Some(c) = self.theme.track_colors.get(i % n) {
                t.color = *c;
            }
        }
        s
    }

    /// No session is open: the one in front is the blank stand-in and
    /// none is set aside. The Multitrack editor shows an empty state.
    pub fn no_session(&self) -> bool {
        self.front_is_blank() && self.sessions.parked.is_empty()
    }

    /// The session in front was never saved and nobody has touched it
    /// (nor are files on their way into it).
    pub fn front_is_blank(&self) -> bool {
        self.session_path.is_none()
            && !self
                .sessions
                .batches
                .iter()
                .any(|b| b.session == self.sessions.key)
            && !self.sessions.made
            && self.sessions.source.is_none()
            && !self.session_dirty
            && self.session_history.undo_label().is_none()
            && self.session.markers.is_empty()
            && self
                .session
                .tracks
                .iter()
                .all(|t| t.clips.is_empty() && t.midi.is_empty())
    }

    /// Takes the session in front out, leaving a blank one.
    fn take_front(&mut self) -> Parked {
        let blank = self.blank_session();
        let p = Parked {
            session: std::mem::replace(&mut self.session, blank),
            history: std::mem::replace(&mut self.session_history, History::new(200)),
            path: self.session_path.take(),
            source: self.sessions.source.take(),
            dirty: std::mem::take(&mut self.session_dirty),
            view: std::mem::replace(&mut self.session_view, View::fit(60.0)),
            sel: self.session_sel.take(),
            cursor: std::mem::take(&mut self.session_cursor),
            selected_clip: self.selected_clip.take(),
            selected_track: self.selected_track.take(),
            media_docs: std::mem::take(&mut self.media_docs),
            base: self.session_base.take(),
            key: std::mem::replace(&mut self.sessions.key, new_key()),
            cache: self.sessions.cache.take(),
            storage: self.sessions.storage.take(),
        };
        self.sessions.props_storage = None;
        self.sessions.made = false;
        self.piano_clip = None;
        self.start_marker = None;
        self.gesture_before = None;
        self.session_version += 1;
        p
    }

    fn put_front(&mut self, p: Parked) {
        self.session = p.session;
        self.session_history = p.history;
        self.session_path = p.path;
        self.sessions.source = p.source;
        self.session_dirty = p.dirty;
        self.session_view = p.view;
        self.session_sel = p.sel;
        self.session_cursor = p.cursor;
        self.selected_clip = p.selected_clip;
        self.selected_track = p.selected_track;
        self.media_docs = p.media_docs;
        self.session_base = p.base;
        self.sessions.key = p.key;
        self.sessions.cache = p.cache;
        self.sessions.storage = p.storage;
        self.sessions.made = true;
        self.piano_clip = None;
        self.start_marker = None;
        self.session_version += 1;
    }

    /// Sets the session in front aside (a blank one is dropped), leaving
    /// a blank session in front.
    pub fn park_front(&mut self) {
        if self.is_playing() || self.is_recording() {
            self.stop();
        }
        if self.front_is_blank() {
            self.take_front();
            return;
        }
        let mut p = self.take_front();
        if p.dirty {
            let path = p.path.clone();
            let cache = p.cache.clone();
            write_autosave(
                p.key,
                &mut p.session,
                p.base.as_ref(),
                path.as_deref(),
                cache.as_deref(),
            );
        }
        self.sessions.parked.push(p);
    }

    /// Brings set-aside session `i` to the front.
    pub fn switch_session(&mut self, i: usize) {
        if i >= self.sessions.parked.len() {
            return;
        }
        let p = self.sessions.parked.remove(i);
        self.park_front();
        self.put_front(p);
        self.mode = Mode::Multitrack;
        // Files that finished loading for it meanwhile.
        self.finish_batches();
    }

    /// Runs `f` with set-aside session `i` in front, then puts everything
    /// back where it was.
    fn with_parked(&mut self, i: usize, f: impl FnOnce(&mut State)) {
        if i >= self.sessions.parked.len() {
            return;
        }
        let p = self.sessions.parked.remove(i);
        let front = self.take_front();
        self.put_front(p);
        f(self);
        let p = self.take_front();
        self.put_front(front);
        self.sessions.parked.insert(i, p);
    }

    /// The open session (front: None, set aside: Some(i)) saved at or
    /// opened from `path`.
    pub fn find_open(&self, path: &Path) -> Option<Option<usize>> {
        let hit = |p: &Option<PathBuf>| p.as_deref().is_some_and(|p| same_path(p, path));
        let alt = path.with_extension("audfrm");
        let hit_alt = |p: &Option<PathBuf>| p.as_deref().is_some_and(|p| same_path(p, &alt));
        let altaudio = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("altaudio"));
        if !self.front_is_blank()
            && (hit(&self.session_path)
                || hit(&self.sessions.source)
                || (altaudio && hit_alt(&self.session_path)))
        {
            return Some(None);
        }
        self.sessions
            .parked
            .iter()
            .position(|p| hit(&p.path) || hit(&p.source) || (altaudio && hit_alt(&p.path)))
            .map(Some)
    }

    pub fn remember_recent(&mut self, p: &Path) {
        push_recent(&mut self.sessions.recent, p);
        save_recent(&self.sessions.recent);
    }

    /// File > New Multitrack Session, blank or from a template.
    pub fn new_session(&mut self, template: Option<&Path>) {
        let made = match template {
            None => None,
            Some(t) => match af2_interop::import(t) {
                Ok(i) => Some(i),
                Err(e) => {
                    self.error(e);
                    return;
                }
            },
        };
        self.park_front();
        self.sessions.made = true;
        // Each new session gets its own name in the list.
        let taken: Vec<String> = self
            .sessions
            .parked
            .iter()
            .map(|p| p.session.name.clone())
            .collect();
        self.session.name = untitled_name(&taken);
        if let Some(i) = made {
            let name = std::mem::take(&mut self.session.name);
            self.session = i.session;
            self.session.name = name;
            // A session of its own: a new id, and where it came from.
            self.session_base = i.base.map(|mut b| {
                if let Some(o) = b.as_object_mut() {
                    let from = o.remove("id").unwrap_or(serde_json::Value::Null);
                    o.remove("created");
                    o.insert("template_id".into(), from);
                }
                b
            });
            self.session_version += 1;
            let missing = self.link_session_media();
            if missing > 0 {
                self.error(format!(
                    "{missing} media file(s) in the template could not be found."
                ));
            }
            self.session_view = View::fit(self.session.duration().max(30.0));
        }
        self.mode = Mode::Multitrack;
    }

    /// Asks to save the session in front if it has changes. False: the
    /// user cancelled (or the save did not happen).
    fn settle_front(&mut self) -> bool {
        if !self.session_dirty || self.front_is_blank() {
            return true;
        }
        match ask_save(&format!("\"{}\"", self.session.name)) {
            Answer::Save => self.save_front(false),
            Answer::Discard => true,
            Answer::Cancel => false,
        }
    }

    /// Closes the session in front (asking to save first); the last one
    /// set aside comes forward. False when cancelled.
    pub fn close_front(&mut self) -> bool {
        if !self.settle_front() {
            return false;
        }
        if self.is_playing() || self.is_recording() {
            self.stop();
        }
        delete_autosave(self.sessions.key);
        let gone = self.take_front();
        self.sessions.batches.retain(|b| b.session != gone.key);
        if let Some(cache) = gone.cache {
            self.forget_cache(&cache);
        }
        if let Some(p) = self.sessions.parked.pop() {
            self.put_front(p);
            self.finish_batches();
        }
        true
    }

    pub fn close_parked(&mut self, i: usize) -> bool {
        if i >= self.sessions.parked.len() {
            return false;
        }
        self.switch_session(i);
        self.close_front()
    }

    /// Closes every session, asking for each. False when cancelled.
    pub fn close_all_sessions(&mut self) -> bool {
        loop {
            if self.front_is_blank() && self.sessions.parked.is_empty() {
                return true;
            }
            if !self.close_front() {
                return false;
            }
        }
    }

    /// Saves the session in front: to its file, or asking where (always
    /// with `save_as`). True when it was saved.
    pub fn save_front(&mut self, save_as: bool) -> bool {
        // Saved before and not Save As: straight to its file. Otherwise the
        // Save As dialog asks (and saves when OK is pressed).
        if self.session_path.is_some() && !save_as {
            return self.save_front_native(false);
        }
        crate::session_save::open(self);
        false
    }

    /// As [`State::save_front`], asking where with the system's dialog (for
    /// a session saved while set aside, which the in-app dialog can't do).
    pub fn save_front_native(&mut self, save_as: bool) -> bool {
        let path = match (&self.session_path, save_as) {
            // Switched to keep its audio the other way: the file of that kind.
            (Some(p), false) => Some(switched_path(p, self.storage())),
            _ => {
                let want = match self.session_path {
                    Some(_) => self.storage(),
                    None => self.prefs.session_storage.for_new(self.sessions.storage),
                };
                let folder = ("AudiForm session, audio in a folder", "audfrm");
                let one = ("AudiForm session, everything in one file", pack::EXT);
                let (a, b) = if want == Storage::OneFile {
                    (one, folder)
                } else {
                    (folder, one)
                };
                let mut d = crate::file_dialog::FileDialog::new()
                    .set_file_name(format!("{}.{}", self.session.name, want.ext()))
                    .add_filter(a.0, &[a.1])
                    .add_filter(b.0, &[b.1])
                    .add_filter("AudiForm 2 model dump", &["af2", "af27"]);
                // The session's own folder, else where one was last saved.
                let dir = self
                    .session_path
                    .as_ref()
                    .and_then(|p| p.parent())
                    .map(|p| p.to_path_buf())
                    .or_else(|| self.prefs.session_folder.clone().filter(|f| f.is_dir()));
                if let Some(dir) = dir {
                    d = d.set_directory(dir);
                }
                d.save_file()
            }
        };
        let Some(path) = path else { return false };
        let folder = path.parent().map(|p| p.to_path_buf());
        self.save_session_to(path);
        let saved = !self.session_dirty;
        if saved && folder.is_some() && self.prefs.session_folder != folder {
            self.prefs.session_folder = folder;
            self.prefs.save();
        }
        saved
    }

    /// File > Save All: every open session with changes, and any never
    /// saved that has something in it.
    pub fn save_all(&mut self) {
        if !self.front_is_blank() && (self.session_dirty || self.session_path.is_none()) {
            self.save_front(false);
        }
        for i in 0..self.sessions.parked.len() {
            let p = &self.sessions.parked[i];
            if p.dirty || p.path.is_none() {
                self.with_parked(i, |st| {
                    st.save_front_native(false);
                });
            }
        }
    }

    /// Sessions with unsaved changes, front first.
    pub fn unsaved_sessions(&self) -> Vec<String> {
        let mut v = Vec::new();
        if self.session_dirty && !self.front_is_blank() {
            v.push(self.session.name.clone());
        }
        v.extend(
            self.sessions
                .parked
                .iter()
                .filter(|p| p.dirty)
                .map(|p| p.session.name.clone()),
        );
        v
    }

    /// The window is closing. False: keep it open (the user cancelled or
    /// a save did not happen).
    pub fn may_quit(&mut self) -> bool {
        let unsaved = self.unsaved_sessions();
        if !unsaved.is_empty() {
            let what = if unsaved.len() == 1 {
                format!("\"{}\"", unsaved[0])
            } else {
                format!("{} open sessions", unsaved.len())
            };
            match ask_save(&format!("{what} before quitting")) {
                Answer::Save => {
                    self.save_all();
                    if !self.unsaved_sessions().is_empty() {
                        return false;
                    }
                }
                Answer::Discard => {}
                Answer::Cancel => return false,
            }
        }
        crate::record_input::before_exit(self);
        clean_exit();
        true
    }

    /// File > Save as Session Template: the session as it is (tracks,
    /// levels, clips, markers) as a template for new sessions.
    pub fn save_template(&mut self) {
        let dir = templates_dir();
        let _ = std::fs::create_dir_all(&dir);
        let Some(path) = crate::file_dialog::FileDialog::new()
            .set_directory(&dir)
            .set_file_name(format!("{}.audfrm", self.session.name))
            .add_filter("Session template", &["audfrm"])
            .save_file()
        else {
            return;
        };
        let mut s = self.session.clone();
        match af2_interop::audfrm::save(&mut s, self.session_base.as_ref(), &path) {
            Ok(_) => self.toast(format!(
                "Saved the template {}",
                path.file_stem().unwrap_or_default().to_string_lossy()
            )),
            Err(e) => self.error(e),
        }
    }

    /// Asks for session media files and loads them, linking any already
    /// open. Returns how many could not be found.
    pub fn link_session_media(&mut self) -> usize {
        let media: Vec<_> = self.session.media.clone();
        let mut missing = 0;
        for m in media {
            match &m.path {
                Some(p) if p.exists() => {
                    if let Some(d) = self
                        .docs
                        .iter()
                        .find(|d| d.path.as_deref().is_some_and(|q| same_path(q, p)))
                    {
                        let id = d.id;
                        self.link_media(m.id, id);
                    } else if !self.jobs.iter().any(|j| j.path() == p) {
                        self.load_file(p.clone(), None);
                    }
                }
                _ => missing += 1,
            }
        }
        missing
    }

    // ------------------------------------------------------------- media

    /// The session's media folder, when it has been saved (none for a
    /// session that keeps its audio in its file: that is gathered in when
    /// it is saved).
    pub fn copy_target(&self) -> Option<CopyTo> {
        if self.storage() == Storage::OneFile {
            return None;
        }
        let dir = self.session_path.as_ref()?.parent()?.to_path_buf();
        let folder = self.prefs.media_folder.trim();
        let folder = if folder.is_empty() { "Audio" } else { folder };
        Some(CopyTo {
            media_dir: dir.join(folder),
            session_dir: dir,
        })
    }

    /// Where `n` files coming into the session are copied, by the Session
    /// Media setting (asking when it says so).
    fn import_copy_target(&self, n: usize) -> Option<CopyTo> {
        let to = self.copy_target()?;
        match self.prefs.media_policy {
            MediaPolicy::Leave => None,
            MediaPolicy::Copy => Some(to),
            MediaPolicy::Ask => {
                let what = if n == 1 {
                    "the file".to_string()
                } else {
                    format!("the {n} files")
                };
                ask_yes_no(&format!(
                    "Copy {what} into the session's {} folder?",
                    to.media_dir
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                ))
                .then_some(to)
            }
        }
    }

    /// The document open for `path`, if any.
    pub fn doc_for_path(&self, path: &Path) -> Option<DocId> {
        self.docs
            .iter()
            .find(|d| d.path.as_deref().is_some_and(|q| same_path(q, path)))
            .map(|d| d.id)
    }

    /// Brings files (and folders) into the session, laid out by `layout`
    /// once they have all loaded. Sessions among them are opened.
    pub fn import_paths(&mut self, paths: Vec<PathBuf>, layout: Layout) {
        self.import_paths_from(paths, layout, None);
    }

    /// The first new track's place in a drop starting now.
    pub fn new_drop(&mut self) -> NewTrack {
        let drop = self.sessions.next_batch;
        self.sessions.next_batch += 1;
        NewTrack {
            session: self.sessions.key,
            drop,
            n: 0,
        }
    }

    /// Moves `id`, a track just added at the end for a drop, above the
    /// drop's tracks that come after it and are there already.
    pub fn settle_new_track(&mut self, place: NewTrack, id: TrackId) {
        if place.session != self.sessions.key {
            return;
        }
        let made = &mut self.sessions.dropped_tracks;
        made.retain(|(p, _)| p.drop + 16 > place.drop);
        let next = made
            .iter()
            .filter(|(p, _)| (p.session, p.drop) == (place.session, place.drop) && p.n > place.n)
            .filter_map(|(_, t)| self.session.track_index(*t))
            .min();
        made.push((place, id));
        if let Some(i) = next {
            self.session.move_track(id, i);
        }
    }

    /// [`State::import_paths`] for the rest of a drop whose new tracks
    /// start at `order`.
    pub fn import_paths_from(
        &mut self,
        paths: Vec<PathBuf>,
        layout: Layout,
        order: Option<NewTrack>,
    ) {
        let Found {
            audio,
            midi,
            sessions,
        } = expand_paths(&paths);
        self.say_unreadable(&paths);
        for s in sessions {
            self.open_session(&s);
        }
        // Read before anything changes: a bad file leaves nothing behind.
        let midi = self.read_midi(&midi);
        if audio.is_empty() && midi.is_empty() {
            return;
        }
        // Big files (a video) take a while to read: say they're coming.
        let names: Vec<String> = audio.iter().map(|p| file_name(p)).collect();
        match names.as_slice() {
            [] => {}
            [one] => self.toast(format!("Adding {one}...")),
            many => self.toast(format!("Adding {} files...", many.len())),
        }
        // (MIDI is kept in the session itself: nothing to copy.)
        let copy = (!audio.is_empty())
            .then(|| self.import_copy_target(audio.len()))
            .flatten();
        // A session with nothing in it takes the file's tempo; one with
        // clips or a tempo map of its own is asked about.
        let tempo = if !midi
            .iter()
            .any(|m| m.smf.tempo_differs(&self.session.tempo))
        {
            TempoPick::Session
        } else if self.takes_file_tempo() {
            TempoPick::File
        } else {
            TempoPick::Ask
        };
        let id = self.sessions.next_batch;
        self.sessions.next_batch += 1;
        let mut slots = Vec::with_capacity(audio.len());
        for (i, p) in audio.into_iter().enumerate() {
            match self.doc_for_path(&p) {
                Some(d) => slots.push(Slot::Ready(d)),
                None => {
                    slots.push(Slot::Pending);
                    self.load_into(p, Some((id, i)), copy.clone());
                }
            }
        }
        self.sessions
            .batches
            .push(ImportBatch {
                id,
                session: self.sessions.key,
                layout,
                slots,
                order,
                midi,
                tempo,
            });
        self.finish_batches();
    }

    /// The session in front has no clips and no tempo changes: a MIDI file
    /// brings its tempo without asking.
    pub fn takes_file_tempo(&self) -> bool {
        !self.session.tempo.has_changes()
            && self
                .session
                .tracks
                .iter()
                .all(|t| t.clips.is_empty() && t.midi.is_empty())
    }

    /// Reads MIDI files for an import. One that can't be read, or has no
    /// notes, is said and left out.
    fn read_midi(&mut self, paths: &[PathBuf]) -> Vec<MidiFile> {
        let mut out = Vec::new();
        for p in paths {
            let read = std::fs::read(p)
                .map_err(|e| e.to_string())
                .and_then(|b| {
                    af2_interop::smf::read(&b).map_err(|e| crate::tempo::smf_error(&e))
                })
                .and_then(|smf| {
                    if smf.tracks.is_empty() {
                        return Err(tr("The MIDI file has no notes.").to_string());
                    }
                    Ok(smf)
                });
            match read {
                Ok(smf) => out.push(MidiFile {
                    name: p
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string(),
                    smf,
                }),
                Err(why) => self.error(tr!("{0} was not imported. {1}", file_name(p), why)),
            }
        }
        out
    }

    /// Dropped or chosen files that are neither audio nor a session (and
    /// not folders, which are searched): said, rather than left out
    /// silently.
    pub fn say_unreadable(&mut self, paths: &[PathBuf]) {
        let skipped: Vec<String> = paths
            .iter()
            .filter(|p| p.is_file())
            .filter(|p| {
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                !is_session_ext(&ext)
                    && !is_midi_ext(&ext)
                    && !af2_io::EXTENSIONS.contains(&ext.as_str())
            })
            .map(|p| file_name(p))
            .collect();
        if !skipped.is_empty() {
            self.error(format!(
                "AudiForm 2 can't open {}: not an audio, video, MIDI or session format it reads.",
                skipped.join(", ")
            ));
        }
    }

    /// Puts open documents into the session in one step.
    pub fn import_docs(&mut self, docs: Vec<DocId>, layout: Layout) {
        if docs.is_empty() {
            return;
        }
        self.place_batch(&docs, &[], layout, None, false);
    }

    /// A finished load for a batch slot.
    pub fn batch_loaded(&mut self, batch: (u64, usize), doc: Option<DocId>) {
        if let Some(b) = self.sessions.batches.iter_mut().find(|b| b.id == batch.0) {
            if let Some(s) = b.slots.get_mut(batch.1) {
                *s = doc.map_or(Slot::Failed, Slot::Ready);
            }
        }
    }

    /// Places every batch for the session in front whose files have all
    /// loaded and whose tempo is settled. Those for a session set aside
    /// wait until it is in front again.
    pub fn finish_batches(&mut self) {
        let mut i = 0;
        while i < self.sessions.batches.len() {
            let b = &self.sessions.batches[i];
            if b.session != self.sessions.key
                || b.slots.contains(&Slot::Pending)
                || b.tempo == TempoPick::Ask
            {
                i += 1;
                continue;
            }
            let b = self.sessions.batches.remove(i);
            let docs: Vec<DocId> = b
                .slots
                .iter()
                .filter_map(|s| match s {
                    Slot::Ready(d) => Some(*d),
                    _ => None,
                })
                .collect();
            let failed = b.slots.len() - docs.len();
            if failed > 0 {
                self.error(format!(
                    "{failed} file(s) could not be read and were left out."
                ));
            }
            if !docs.is_empty() || !b.midi.is_empty() {
                let file_tempo = b.tempo == TempoPick::File;
                self.place_batch(&docs, &b.midi, b.layout, b.order, file_tempo);
            }
        }
    }

    /// Lays `docs` and then the `midi` files out in the session as one
    /// undoable step, the session taking the MIDI's tempo with `file_tempo`.
    fn place_batch(
        &mut self,
        docs: &[DocId],
        midi: &[MidiFile],
        layout: Layout,
        order: Option<NewTrack>,
        file_tempo: bool,
    ) {
        let before = self.session.clone();
        let was_empty = self
            .session
            .tracks
            .iter()
            .all(|t| t.clips.is_empty() && t.midi.is_empty());
        let lengths: Vec<f64> = docs
            .iter()
            .map(|d| self.doc_by_id(*d).map_or(0.0, |d| d.duration()))
            .collect();
        let audio: Vec<bool> = self
            .session
            .tracks
            .iter()
            .map(|t| t.kind == TrackKind::Audio)
            .collect();
        let placements = match layout {
            Layout::Drop { track, at, alt } => {
                let target = track.and_then(|id| self.session.track_index(id));
                layout_drop(&lengths, &audio, target, at, alt)
            }
            Layout::AsTracks => layout_as_tracks(docs.len()),
        };
        let tracks: Vec<TrackId> = self.session.tracks.iter().map(|t| t.id).collect();
        let mut new_tracks: Vec<TrackId> = Vec::new();
        let mut last = None;
        let mut added = Vec::new();
        for (&doc, pl) in docs.iter().zip(placements) {
            let track = match pl.lane {
                Lane::Track(i) => tracks[i],
                Lane::New(k) => {
                    while new_tracks.len() <= k {
                        let name = self
                            .doc_by_id(doc)
                            .map(|d| strip_speaker_number(&d.name))
                            .unwrap_or_default();
                        let id = self.session.add_track_of(TrackKind::Audio);
                        let n = self.session.tracks.len() - 1;
                        let colors = &self.theme.track_colors;
                        let color = colors.get(n % colors.len().max(1)).copied();
                        if let Some(t) = self.session.track_mut(id) {
                            if !name.is_empty() {
                                t.name = name;
                            }
                            if let Some(c) = color {
                                t.color = c;
                            }
                        }
                        new_tracks.push(id);
                    }
                    new_tracks[k]
                }
            };
            if let Some(m) = self.media_for_doc(doc) {
                // A video's picture goes on the video track, its sound here.
                if let Some(p) = self.doc_by_id(doc).and_then(|d| d.path.clone()) {
                    crate::video::take_from_placed(self, &p, pl.start);
                }
                let clip = self.session.add_clip(track, m, pl.start);
                added.extend(clip);
                last = clip.or(last);
            }
        }
        crate::surround::settle(self, &added);
        let had = self.session.tracks.len();
        let notes = self.place_midi(midi, layout, file_tempo);
        if last.is_none() && new_tracks.is_empty() && notes.is_empty() {
            return;
        }
        if let Some(first) = order {
            let midi_tracks = self.session.tracks[had..].iter().map(|t| t.id);
            let new: Vec<TrackId> = new_tracks.iter().copied().chain(midi_tracks).collect();
            for (k, id) in new.into_iter().enumerate() {
                self.settle_new_track(first.plus(k), id);
            }
        }
        self.selected_clip = last.or(notes.first().copied());
        if let (None, Some(&c)) = (last, notes.first()) {
            self.selected_track = self
                .session
                .find_midi(c)
                .map(|(ti, _)| self.session.tracks[ti].id);
        }
        let label = if docs.is_empty() {
            tr("Import MIDI File").to_string()
        } else if !notes.is_empty() {
            tr!("Add {0} Clips", docs.len() + notes.len())
        } else if docs.len() == 1 {
            tr("Add Clip").to_string()
        } else {
            tr!("Add {0} Clips", docs.len())
        };
        self.commit_session(&label, before);
        crate::surround::offer(self, &added);
        if file_tempo {
            self.live_metronome();
        }
        self.mode = Mode::Multitrack;
        if was_empty {
            self.session_view = View::fit(self.session.duration().max(10.0) * 1.05);
        }
    }

    /// Puts MIDI files into the session (no undo step of its own): where
    /// they were dropped ([`layout_midi`]), or on new tracks at their own
    /// places. New tracks are named after the file and get the sound it
    /// asks for. The new clips.
    fn place_midi(
        &mut self,
        files: &[MidiFile],
        layout: Layout,
        file_tempo: bool,
    ) -> Vec<ClipId> {
        use af2_interop::smf;
        if files.is_empty() {
            return Vec::new();
        }
        let secs = match layout {
            Layout::Drop { at, .. } => at,
            Layout::AsTracks => 0.0,
        };
        let taken = files
            .iter()
            .find(|f| file_tempo && f.smf.tempo_differs(&self.session.tempo));
        let at = match taken {
            Some(f) => smf::adopt_tempo(&mut self.session, &f.smf.tempo, secs),
            None => midi_beat(&self.session.tempo, secs),
        };
        let old = self.session.tracks.len();
        let mut clips = Vec::new();
        match layout {
            Layout::AsTracks => {
                for f in files {
                    for id in smf::add_to_session(&mut self.session, &f.smf, false) {
                        let t = self.session.track_mut(id).expect("just added");
                        clips.extend(t.midi.iter().map(|c| c.id));
                    }
                }
            }
            Layout::Drop { track, alt, .. } => {
                let tracks: Vec<TrackId> = self.session.tracks.iter().map(|t| t.id).collect();
                let takes: Vec<bool> = self
                    .session
                    .tracks
                    .iter()
                    .map(|t| t.kind == TrackKind::Midi)
                    .collect();
                let target = track.and_then(|id| self.session.track_index(id));
                let sizes: Vec<(usize, f64)> = files
                    .iter()
                    .map(|f| (f.smf.tracks.len(), f.smf.beats()))
                    .collect();
                let places = layout_midi(&sizes, &takes, target, at, alt);
                let mut made: Vec<TrackId> = Vec::new();
                for ((f, &(parts, len)), places) in files.iter().zip(&sizes).zip(places) {
                    for (part, pl) in f.smf.tracks.iter().zip(places) {
                        let id = match pl.lane {
                            Lane::Track(i) => tracks[i],
                            Lane::New(k) => {
                                if k == made.len() {
                                    let id = self.session.add_track_of(TrackKind::Midi);
                                    let t = self.session.track_mut(id).expect("just added");
                                    t.name = if parts == 1 {
                                        f.name.clone()
                                    } else {
                                        format!("{} - {}", f.name, part.name)
                                    };
                                    smf::set_sound(t, part);
                                    made.push(id);
                                }
                                made[k]
                            }
                        };
                        let name = if parts == 1 { &f.name } else { &part.name };
                        clips.extend(smf::add_part(
                            &mut self.session,
                            id,
                            part,
                            name,
                            pl.start,
                            len,
                        ));
                    }
                }
            }
        }
        let colors = &self.theme.track_colors;
        for (n, t) in self.session.tracks.iter_mut().enumerate().skip(old) {
            if let Some(c) = colors.get(n % colors.len().max(1)) {
                t.color = *c;
            }
        }
        if layout == Layout::AsTracks {
            let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
            self.toast(tr!(
                "Imported {0} track(s) from {1}",
                self.session.tracks.len() - old,
                names.join(", ")
            ));
        }
        let moved = taken.map_or(0, |f| f.smf.moved);
        if moved > 0 {
            self.toast(tr!(
                "{0} tempo or time signature event(s) were inside a bar and moved to the nearest bar line",
                moved
            ));
        }
        let programs: usize = files.iter().map(|f| f.smf.later_programs()).sum();
        if programs > 0 {
            self.toast(tr!(
                "{0} program change(s) partway through were left out: a MIDI track plays one instrument",
                programs
            ));
        }
        clips
    }

    /// Media items no clip uses that were never saved with the session
    /// (they came in and went out again in this run). A saved session
    /// only lists files that are in it.
    pub fn prune_unsaved_media(&mut self) {
        let used: std::collections::HashSet<MediaId> = self
            .session
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter().map(|c| c.media))
            .collect();
        let saved: std::collections::HashSet<String> = self
            .session_base
            .as_ref()
            .and_then(|b| b["media"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|m| m["id"].as_str().map(str::to_string))
            .collect();
        let gone: Vec<MediaId> = self
            .session
            .media
            .iter()
            .filter(|m| {
                !used.contains(&m.id) && !m.ext_id.as_ref().is_some_and(|e| saved.contains(e))
            })
            .map(|m| m.id)
            .collect();
        if gone.is_empty() {
            return;
        }
        self.session.media.retain(|m| !gone.contains(&m.id));
        self.media_docs.retain(|m, _| !gone.contains(m));
    }

    /// On save: files that came into the session in this run and still
    /// sit outside its folder are copied in (Session Media setting).
    /// Files the session already had are left where its file says.
    pub fn copy_new_media_on_save(&mut self, session_file: &Path) {
        if !self.prefs.copy_on_save || self.prefs.media_policy == MediaPolicy::Leave {
            return;
        }
        let Some(dir) = session_file.parent() else {
            return;
        };
        let folder = self.prefs.media_folder.trim();
        let to = CopyTo {
            session_dir: dir.to_path_buf(),
            media_dir: dir.join(if folder.is_empty() { "Audio" } else { folder }),
        };
        let saved: std::collections::HashSet<String> = self
            .session_base
            .as_ref()
            .and_then(|b| b["media"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|m| m["id"].as_str().map(str::to_string))
            .collect();
        let mut moves = Vec::new();
        for m in &self.session.media {
            if m.ext_id.as_ref().is_some_and(|e| saved.contains(e)) {
                continue;
            }
            if let Some(p) = m.path.as_ref().filter(|p| p.is_file()) {
                if !inside(p, dir) {
                    moves.push((m.id, p.clone()));
                }
            }
        }
        let mut failed = 0;
        for (id, from) in moves {
            match to.place(&from) {
                Ok(dest) => self.repath(id, &from, dest),
                Err(_) => failed += 1,
            }
        }
        if failed > 0 {
            self.error(format!(
                "{failed} file(s) could not be copied into the session folder."
            ));
        }
    }

    /// On save: audio the session's clips use that has no file of its own
    /// yet (a recording, a new or generated file, a mixdown put on a
    /// track) is written into the session's media folder, whatever the
    /// Session Media setting, so the saved session opens again with all
    /// its audio. 24-bit FLAC for a 24-bit session (16-bit FLAC for a
    /// 16-bit one), 32-bit float WAV for a 32-bit session or for audio
    /// over full scale (FLAC would clip it). A take still waiting in the
    /// recordings folder and an AI result not kept yet count as unsaved too. Returns how many files
    /// were written.
    pub fn write_unsaved_media(&mut self, session_file: &Path) -> usize {
        let Some(dir) = session_file.parent().map(Path::to_path_buf) else {
            return 0;
        };
        let used: std::collections::HashSet<MediaId> = self
            .session
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter().map(|c| c.media))
            .collect();
        let takes = crate::state::data_dir().join("recordings");
        // A file whose document got its path after it went on a track
        // (a take saved in the background): the session takes it too.
        for m in &mut self.session.media {
            if m.path.is_none() {
                let doc_path = self
                    .media_docs
                    .get(&m.id)
                    .and_then(|d| self.docs.iter().find(|x| x.id == *d))
                    .and_then(|d| d.path.clone());
                if let Some(p) = doc_path.filter(|p| p.is_file() && !inside(p, &takes) && !crate::ai_results::holds(p)) {
                    m.path = Some(p);
                }
            }
        }
        let unsaved: Vec<(MediaId, DocId)> = self
            .session
            .media
            .iter()
            .filter(|m| used.contains(&m.id) && !self.session.linked.contains_key(&m.id))
            .filter_map(|m| {
                let d = *self.media_docs.get(&m.id)?;
                let doc = self.doc_by_id(d)?;
                let file = m.path.clone().or_else(|| doc.path.clone());
                let has_file = file.is_some_and(|p| p.is_file() && !inside(&p, &takes) && !crate::ai_results::holds(&p));
                (!has_file).then_some((m.id, d))
            })
            .collect();
        if unsaved.is_empty() {
            return 0;
        }
        let folder = self.prefs.media_folder.trim();
        let media_dir = dir.join(if folder.is_empty() { "Audio" } else { folder });
        if let Err(e) = std::fs::create_dir_all(&media_dir) {
            self.error(format!("Could not make the session's media folder: {e}"));
            return 0;
        }
        let bits = self.session.bit_depth;
        let mut written = 0;
        let mut failed = Vec::new();
        for (m, d) in unsaved {
            let Some(doc) = self.doc_by_id(d) else {
                continue;
            };
            let buf = doc.buf.clone();
            let ext = if bits >= 32 {
                "wav"
            } else {
                crate::new_dialogs::lossless_ext(&buf)
            };
            let stem = Path::new(&doc.name)
                .file_stem()
                .map(|s| af2_io::export::safe_file_name(&s.to_string_lossy()))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "Audio".into());
            let name = format!("{stem}.{ext}");
            let mut dest = media_dir.join(&name);
            let mut n = 2;
            while dest.exists() {
                dest = media_dir.join(numbered(&name, n));
                n += 1;
            }
            let part = dest.with_extension(format!("{ext}.part"));
            let res = crate::new_dialogs::write_lossless(&part, &buf, bits.min(24))
                .and_then(|_| std::fs::rename(&part, &dest).map_err(|e| e.to_string()));
            match res {
                Ok(()) => {
                    written += 1;
                    if let Some(item) = self.session.media.iter_mut().find(|i| i.id == m) {
                        item.path = Some(dest.clone());
                        item.duration = buf.duration_secs();
                        item.rate = buf.rate;
                        item.channels = buf.num_channels() as u16;
                    }
                    if let Some(doc) = self.docs.iter_mut().find(|x| x.id == d) {
                        doc.path = Some(dest.clone());
                        doc.dirty = false;
                    }
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&part);
                    failed.push(format!("{stem}: {e}"));
                }
            }
        }
        // (Into a one-file session's unpacked folder: it is just saved.)
        if written > 0 && !inside(&dir, &cache_root()) {
            self.toast(format!(
                "Saved {written} new audio file{} into {}",
                if written == 1 { "" } else { "s" },
                media_dir.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
        if !failed.is_empty() {
            self.error(format!(
                "Some new audio could not be saved with the session: {}",
                failed.join("; ")
            ));
        }
        written
    }

    /// Points media `id`, and the Files panel's document for `from`, at
    /// `dest`.
    fn repath(&mut self, id: MediaId, from: &Path, dest: PathBuf) {
        if let Some(m) = self.session.media.iter_mut().find(|m| m.id == id) {
            m.path = Some(dest.clone());
        }
        for d in &mut self.docs {
            if d.path.as_deref().is_some_and(|p| same_path(p, from)) {
                d.path = Some(dest.clone());
            }
        }
    }

    /// Session save keeps the Waveform editor's unsaved edits to files the
    /// session uses: written into the file when it is a WAV in the session
    /// folder, otherwise as "<name> (edited).wav" in the media folder, the
    /// session and the Files panel moving to it. The original is untouched.
    pub fn keep_waveform_edits(&mut self, session_file: &Path) {
        let Some(dir) = session_file.parent().map(Path::to_path_buf) else {
            return;
        };
        let used: std::collections::HashSet<MediaId> = self
            .session
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter().map(|c| c.media))
            .collect();
        let edited: Vec<(MediaId, DocId)> = self
            .media_docs
            .iter()
            .filter(|(m, d)| used.contains(m) && self.doc_by_id(**d).is_some_and(|d| d.dirty))
            .map(|(m, d)| (*m, *d))
            .collect();
        let folder = self.prefs.media_folder.trim();
        let media_dir = dir.join(if folder.is_empty() { "Audio" } else { folder });
        for (m, d) in edited {
            let Some(doc) = self.doc_by_id(d) else {
                continue;
            };
            let buf = doc.buf.clone();
            let src = doc.path.clone();
            // FLAC, or float WAV for audio past full scale.
            let ext = crate::new_dialogs::lossless_ext(&buf);
            let wav_inside = src.as_deref().is_some_and(|p| {
                inside(p, &dir) && p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))
            });
            let dest = if wav_inside {
                src.clone().unwrap()
            } else {
                let stem = Path::new(&doc.name)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Audio".into());
                let name = format!("{stem} (edited).{ext}");
                let _ = std::fs::create_dir_all(&media_dir);
                let mut dest = media_dir.join(&name);
                let mut n = 2;
                while dest.exists() {
                    dest = media_dir.join(numbered(&name, n));
                    n += 1;
                }
                dest
            };
            let part = dest.with_extension(format!("{ext}.part"));
            let written = crate::new_dialogs::write_lossless(&part, &buf, self.session.bit_depth)
                .and_then(|_| std::fs::rename(&part, &dest).map_err(|e| e.to_string()));
            match written {
                Ok(()) => {
                    let dur = buf.duration_secs();
                    if let Some(item) = self.session.media.iter_mut().find(|i| i.id == m) {
                        item.path = Some(dest.clone());
                        item.duration = dur;
                        if !wav_inside {
                            item.name = file_name(&dest);
                        }
                    }
                    if let Some(doc) = self.docs.iter_mut().find(|x| x.id == d) {
                        doc.path = Some(dest.clone());
                        doc.name = file_name(&dest);
                        doc.dirty = false;
                    }
                    if !wav_inside {
                        self.toast(format!("Kept the Waveform edits as {}", file_name(&dest)));
                    }
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&part);
                    self.error(format!("Could not keep the Waveform edits: {e}"));
                }
            }
        }
    }

    /// File > Collect Session Media: copies every file the session uses
    /// into its media folder, as one undoable step (Undo points the
    /// session back at the originals; the copies stay).
    pub fn collect_media(&mut self) {
        if self.storage() == Storage::OneFile {
            self.toast(tr("This session keeps its audio in its file: everything it uses goes in each time it is saved."));
            return;
        }
        let Some(to) = self.copy_target() else {
            self.error(tr(
                "Save the session first: its media folder sits beside the session file.",
            ));
            return;
        };
        let before = self.session.clone();
        let wanted: Vec<(MediaId, PathBuf)> = self
            .session
            .media
            .iter()
            .filter_map(|m| m.path.clone().map(|p| (m.id, p)))
            .filter(|(_, p)| p.is_file() && !inside(p, &to.session_dir))
            .collect();
        let (mut n, mut failed) = (0, 0);
        for (id, from) in wanted {
            match copy_in(&from, &to.media_dir) {
                Ok(dest) => {
                    self.repath(id, &from, dest);
                    n += 1;
                }
                Err(_) => failed += 1,
            }
        }
        if n > 0 {
            self.commit_session("Collect Session Media", before);
        }
        let mut msg = match n {
            0 => "Every file is already in the session folder.".to_string(),
            1 => "Copied 1 file into the session folder.".to_string(),
            _ => format!("Copied {n} files into the session folder."),
        };
        if failed > 0 {
            msg.push_str(&format!(" {failed} could not be copied."));
        }
        self.toast(msg);
    }

    /// The document is played by a clip in any open session.
    pub fn doc_used(&self, id: DocId) -> bool {
        let used_in = |s: &Session, md: &HashMap<MediaId, DocId>| {
            s.tracks
                .iter()
                .flat_map(|t| &t.clips)
                .any(|c| md.get(&c.media) == Some(&id))
        };
        used_in(&self.session, &self.media_docs)
            || self
                .sessions
                .parked
                .iter()
                .any(|p| used_in(&p.session, &p.media_docs))
    }

    /// Remove Unused Files: closes every file no clip in any open session
    /// plays. Files with unsaved Waveform edits are closed only after
    /// asking.
    pub fn remove_unused_files(&mut self) {
        let unused: Vec<DocId> = self
            .docs
            .iter()
            .map(|d| d.id)
            .filter(|&d| !self.doc_used(d))
            .collect();
        let edited = unused
            .iter()
            .filter(|&&d| self.doc_by_id(d).is_some_and(|d| d.dirty))
            .count();
        let drop_edited = edited == 0
            || ask_yes_no(&format!(
                "{edited} unused file(s) have unsaved edits. Close them and discard the edits?"
            ));
        let mut n = 0;
        for d in unused {
            if !drop_edited && self.doc_by_id(d).is_some_and(|d| d.dirty) {
                continue;
            }
            self.close_doc(d);
            n += 1;
        }
        self.toast(match n {
            0 => "Every file is in use.".to_string(),
            1 => "Removed 1 unused file.".to_string(),
            _ => format!("Removed {n} unused files."),
        });
    }

    // ---------------------------------------------------------- autosave

    /// Writes recovery copies of every session with unsaved changes, every
    /// few minutes, and keeps this run's lock fresh.
    pub fn autosave(&mut self) {
        if self
            .sessions
            .last_lock
            .is_none_or(|t| t.elapsed().as_secs() >= 30)
        {
            touch_lock();
            self.sessions.last_lock = Some(Instant::now());
        }
        let every = self.prefs.autosave_minutes.max(1) as u64 * 60;
        if !self.prefs.autosave || self.last_autosave.elapsed().as_secs() < every {
            return;
        }
        self.last_autosave = Instant::now();
        if self.session_dirty && !self.front_is_blank() {
            let base = self.session_base.clone();
            let path = self.session_path.clone();
            let cache = self.sessions.cache.clone();
            write_autosave(
                self.sessions.key,
                &mut self.session,
                base.as_ref(),
                path.as_deref(),
                cache.as_deref(),
            );
        }
        for p in &mut self.sessions.parked {
            if p.dirty {
                let path = p.path.clone();
                let cache = p.cache.clone();
                write_autosave(
                    p.key,
                    &mut p.session,
                    p.base.as_ref(),
                    path.as_deref(),
                    cache.as_deref(),
                );
            }
        }
    }

    /// Opens a recovery copy as unsaved work that saves to its own file.
    pub fn recover(&mut self, r: &Recoverable) {
        let text = match std::fs::read_to_string(&r.file) {
            Ok(t) => t,
            Err(e) => {
                self.error(format!("Could not read the recovery copy: {e}"));
                return;
            }
        };
        // Relative media paths count from the session's own file.
        let dir = r
            .note
            .as_ref()
            .and_then(|n| n.path.as_deref())
            .and_then(Path::parent)
            .or_else(|| r.file.parent())
            .unwrap_or(Path::new("."));
        match af2_interop::audfrm::import(&text, dir) {
            Ok(i) => {
                self.park_front();
                self.session = i.session;
                self.session_base = i.base;
                self.session_path = r.note.as_ref().and_then(|n| n.path.clone());
                // A one-file session's audio is still where it was unpacked.
                self.sessions.cache = r
                    .note
                    .as_ref()
                    .and_then(|n| n.cache.clone())
                    .filter(|c| c.is_dir());
                if let Some(c) = &self.sessions.cache {
                    write_owner(c, self.session_path.as_deref());
                }
                self.session_dirty = true;
                self.session_version += 1;
                self.session_view = View::fit(self.session.duration().max(30.0));
                self.session_cursor = self.session.playhead.max(0.0);
                self.mode = Mode::Multitrack;
                let missing = self.link_session_media();
                if missing > 0 {
                    self.error(format!("{missing} media file(s) could not be found."));
                }
                self.toast(format!("Recovered {}", self.session.name));
                discard_recovery(r);
            }
            Err(e) => self.error(e),
        }
    }

    /// Session Properties: name and sample rate, one undoable step.
    pub fn apply_props(&mut self, d: &PropsDraft) {
        if d.name == self.session.name && d.rate == self.session.rate {
            return;
        }
        let before = self.session.clone();
        if !d.name.trim().is_empty() {
            self.session.name = d.name.trim().to_string();
        }
        self.session.rate = d.rate.max(8_000);
        self.commit_session("Session Properties", before);
    }
}

// ------------------------------------------------------- session storage

impl State {
    /// How the session in front keeps its audio (or will, from its next
    /// save).
    pub fn storage(&self) -> Storage {
        if let Some(s) = self.sessions.storage {
            return s;
        }
        match self.session_path.as_deref() {
            Some(p) => Storage::of_path(p).unwrap_or(Storage::Folder),
            None => self.prefs.session_storage.for_new(None),
        }
    }

    /// Sets how the session in front keeps its audio. A saved session
    /// changes at its next save (so it counts as changed now).
    pub fn set_storage(&mut self, s: Storage) {
        let file = self.session_path.as_deref().and_then(Storage::of_path);
        let was = self.storage();
        self.sessions.storage = if file == Some(s) { None } else { Some(s) };
        if self.session_path.is_some() && was != s {
            self.session_dirty = true;
        }
    }

    /// The media subfolder's name.
    pub(crate) fn media_folder_name(&self) -> String {
        let f = self.prefs.media_folder.trim();
        if f.is_empty() {
            "Audio".into()
        } else {
            f.to_string()
        }
    }

    /// Copies every file the session uses that is outside `cache` into it
    /// (the files themselves, not re-encoded), the session following.
    fn gather_media_into(&mut self, cache: &Path) {
        let to = cache.join(self.media_folder_name());
        let moves: Vec<(MediaId, PathBuf)> = self
            .session
            .media
            .iter()
            .filter_map(|m| {
                m.path
                    .clone()
                    .filter(|p| p.is_file() && !inside(p, cache))
                    .map(|p| (m.id, p))
            })
            .collect();
        let mut failed = Vec::new();
        for (id, from) in moves {
            match copy_in(&from, &to) {
                Ok(dest) => self.repath(id, &from, dest),
                Err(e) => failed.push(e),
            }
        }
        if !failed.is_empty() {
            self.error(format!(
                "Some audio could not go into the session file: {}",
                failed.join("; ")
            ));
        }
    }

    /// Saves the session in front as one file at `path`: unsaved audio is
    /// written and every file it uses gathered into its unpacked folder,
    /// then the session and that audio go into the file (through a
    /// temporary file renamed into place).
    pub fn save_pack_to(&mut self, path: PathBuf) {
        self.keep_playhead();
        crate::plugins::capture_all(self);
        let new_file = !self
            .session_path
            .as_deref()
            .is_some_and(|p| same_path(p, &path));
        if new_file {
            if let Some(stem) = path.file_stem() {
                self.session.name = stem.to_string_lossy().to_string();
            }
        }
        let cache = match self.sessions.cache.clone().filter(|d| d.is_dir()) {
            Some(d) => d,
            None => match new_cache(Some(&path)) {
                Ok(d) => d,
                Err(e) => {
                    self.error(e);
                    return;
                }
            },
        };
        self.sessions.cache = Some(cache.clone());
        let home = cache.join(pack::SESSION);
        self.keep_waveform_edits(&home);
        self.write_unsaved_media(&home);
        self.gather_media_into(&cache);
        self.prune_unsaved_media();
        let mut doc = af2_interop::audfrm::export(&mut self.session, self.session_base.as_ref());
        let members = pack_members(&mut doc, &cache);
        let text = match serde_json::to_string_pretty(&doc) {
            Ok(t) => t + "\n",
            Err(e) => {
                self.error(format!("Could not save the session: {e}"));
                return;
            }
        };
        // Backups: the session part as it was, and audio a kept backup
        // needs saved as the new pack replaces the old (back_up_pack).
        let keep = self
            .prefs
            .backups
            .then_some(self.prefs.backups_keep as usize);
        let job = match back_up_pack(&path, keep) {
            Ok(j) => j,
            Err(e) => {
                self.error(tr!("Could not back up the session first: {0}", e));
                None
            }
        };
        let mut media_err = None;
        let written = pack::write_then(&path, &text, &members, |new| {
            if let Some(j) = &job {
                media_err = j.keep_media(new).err();
            }
        });
        if let Some(e) = media_err {
            self.error(tr!("Could not keep the audio a backup needs: {0}", e));
        }
        if written.is_ok() {
            prune_media_store(&path);
        }
        match written {
            Ok(_) => {
                self.session_base = Some(doc);
                self.session_path = Some(path.clone());
                self.sessions.source = Some(path.clone());
                self.sessions.storage = None;
                self.session_dirty = false;
                write_owner(&cache, Some(&path));
                delete_autosave(self.sessions.key);
                self.remember_recent(&path);
                self.toast(format!("Saved {}", path.display()));
            }
            Err(e) => self.error(format!("Could not save the session: {e}")),
        }
    }

    /// Before a one-file session is saved as a session with a folder: its
    /// audio comes out of its unpacked folder into the media folder beside
    /// `session_file`, and the unpacked folder goes.
    pub fn leave_pack_cache(&mut self, session_file: &Path) {
        let Some(cache) = self.sessions.cache.clone() else {
            return;
        };
        let Some(dir) = session_file.parent() else {
            return;
        };
        let to = dir.join(self.media_folder_name());
        let moves: Vec<(MediaId, PathBuf)> = self
            .session
            .media
            .iter()
            .filter_map(|m| {
                m.path
                    .clone()
                    .filter(|p| p.is_file() && inside(p, &cache))
                    .map(|p| (m.id, p))
            })
            .collect();
        let mut failed = Vec::new();
        for (id, from) in moves {
            match copy_in(&from, &to) {
                Ok(dest) => self.repath(id, &from, dest),
                Err(e) => failed.push(e),
            }
        }
        if failed.is_empty() {
            self.sessions.cache = None;
            self.forget_cache(&cache);
        } else {
            self.error(format!(
                "Some audio could not be copied out of the session file: {}",
                failed.join("; ")
            ));
        }
    }

    /// A closed (or switched) one-file session's unpacked folder goes:
    /// files open from it close, unless they have edits or another open
    /// session uses them (those stay open, with no file, and are written
    /// out when saved).
    pub fn forget_cache(&mut self, cache: &Path) {
        let ids: Vec<DocId> = self
            .docs
            .iter()
            .filter(|d| d.path.as_deref().is_some_and(|p| inside(p, cache)))
            .map(|d| d.id)
            .collect();
        for id in ids {
            let keep = self.doc_used(id) || self.doc_by_id(id).is_some_and(|d| d.dirty);
            if keep {
                if let Some(d) = self.docs.iter_mut().find(|d| d.id == id) {
                    d.path = None;
                }
            } else {
                self.close_doc(id);
            }
        }
        drop_cache(cache);
    }

    /// Opens a one-file session: its audio is unpacked into a folder of
    /// its own under AudiForm 2's data folder, and it opens from there.
    pub fn open_pack(&mut self, path: &Path) {
        let cache = match new_cache(Some(path)) {
            Ok(c) => c,
            Err(e) => {
                self.error(e);
                return;
            }
        };
        let imported =
            pack::read(path, &cache).and_then(|t| af2_interop::audfrm::import(&t, &cache));
        let imp = match imported {
            Ok(i) => i,
            Err(e) => {
                drop_cache(&cache);
                self.error(e);
                return;
            }
        };
        self.park_front();
        self.session = imp.session;
        self.session_base = imp.base;
        self.session_history.clear();
        self.session_path = Some(path.to_path_buf());
        self.sessions.source = Some(path.to_path_buf());
        self.sessions.cache = Some(cache);
        self.sessions.storage = None;
        self.session_dirty = false;
        self.session_version += 1;
        self.media_docs.clear();
        self.selected_clip = None;
        self.session_view = View::fit(self.session.duration().max(30.0));
        self.session_cursor = self.session.playhead.max(0.0);
        self.mode = Mode::Multitrack;
        let missing = self.link_session_media();
        self.remember_recent(path);
        self.toast(format!("Opened {}", file_name(path)));
        if missing > 0 {
            self.error(format!("{missing} media file(s) could not be found."));
        }
        for n in imp.notices {
            self.toast(n);
        }
    }

    /// File > Restore From Backup: opens `backup` (a copy of a session file
    /// as it was, or a one-file session's session part with its audio
    /// gathered from the pack and the media store) as a new session that
    /// has never been saved, so the next save asks where. The session it
    /// came from is set aside, and its file is never written.
    pub fn restore_backup(&mut self, backup: &Path) {
        let is_pack = backup
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(PACK_BACKUP_EXT));
        // Relative media paths count from the session's own folder.
        let home = backup
            .parent()
            .and_then(Path::parent)
            .unwrap_or(Path::new("."))
            .to_path_buf();
        let (imported, cache, missing_audio) = if is_pack {
            match unpack_pack_backup(backup) {
                Ok((text, cache, missing)) => (
                    af2_interop::audfrm::import(&text, &cache),
                    Some(cache),
                    missing,
                ),
                Err(e) => {
                    self.error(e);
                    return;
                }
            }
        } else {
            let r = std::fs::read_to_string(backup)
                .map_err(|e| format!("Could not read {}: {e}", backup.display()))
                .and_then(|t| af2_interop::audfrm::import(&t, &home));
            (r, None, 0)
        };
        let imp = match imported {
            Ok(i) => i,
            Err(e) => {
                if let Some(c) = &cache {
                    drop_cache(c);
                }
                self.error(e);
                return;
            }
        };
        self.park_front();
        self.session = imp.session;
        self.session.name = format!("{} (restored)", self.session.name);
        self.session_base = imp.base;
        self.session_history.clear();
        self.session_path = None;
        self.sessions.source = None;
        self.sessions.cache = cache;
        self.sessions.storage = Some(if is_pack {
            Storage::OneFile
        } else {
            Storage::Folder
        });
        self.sessions.made = true;
        self.session_dirty = true;
        self.session_version += 1;
        self.media_docs.clear();
        self.selected_clip = None;
        self.session_view = View::fit(self.session.duration().max(30.0));
        self.session_cursor = self.session.playhead.max(0.0);
        self.mode = Mode::Multitrack;
        let missing = self.link_session_media();
        self.toast(tr!(
            "Opened the backup from {0} UTC as a new session: save it where you like",
            backup_stamp_of(backup)
                .map(|s| stamp_shown(&s))
                .unwrap_or_default()
        ));
        if missing > 0 || missing_audio > 0 {
            self.error(tr!(
                "{0} media file(s) could not be found.",
                missing.max(missing_audio)
            ));
        }
    }
}

/// The time stamp in a backup's file name.
fn backup_stamp_of(backup: &Path) -> Option<String> {
    let n = file_name(backup);
    let (rest, _) = n.rsplit_once('.')?;
    let s = rest.get(rest.len().checked_sub(19)?..)?;
    let b = s.as_bytes();
    let ok = b.iter().enumerate().all(|(i, c)| match i {
        4 | 7 | 13 | 16 => *c == b'-',
        10 => *c == b' ',
        _ => c.is_ascii_digit(),
    });
    ok.then(|| s.to_string())
}

/// File > Restore From Backup... for the session in front.
pub fn open_restore(st: &mut State) {
    if let Some(p) = st.session_path.clone() {
        let list = list_backups(&p);
        st.sessions.restore = Some((p, list));
    }
}

/// The session document's media paths inside `cache` become the names of
/// the pack's members (absolute and relative alike, so the document names
/// nothing on this computer); returns the members.
fn pack_members(doc: &mut serde_json::Value, cache: &Path) -> Vec<pack::Member> {
    let mut members = Vec::new();
    let Some(list) = doc.get_mut("media").and_then(|m| m.as_array_mut()) else {
        return members;
    };
    for m in list {
        let Some(p) = m["path"]
            .as_str()
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
        else {
            continue;
        };
        if !p.is_file() {
            continue;
        }
        let Some(name) = member_name(&p, cache) else {
            continue;
        };
        m["path"] = serde_json::json!(name);
        m["relative_path"] = serde_json::json!(name);
        members.push(pack::Member { name, src: p });
    }
    members
}

pub fn discard_recovery(r: &Recoverable) {
    let _ = std::fs::remove_file(&r.file);
    let _ = std::fs::remove_file(r.file.with_extension("json"));
    if let Some(c) = r.note.as_ref().and_then(|n| n.cache.as_deref()) {
        drop_cache(c);
    }
}

// ---------------------------------------------------------------- windows

/// File > Restore From Backup: the session's backups, newest first, each
/// opening as a new unsaved session.
fn restore_window(ctx: &egui::Context, st: &mut State) {
    let Some((file, list)) = st.sessions.restore.take() else {
        return;
    };
    let mut open = true;
    let mut close = false;
    let mut pick: Option<PathBuf> = None;
    crate::ui::popup(
        ctx,
        egui::Id::new(("af2-popup", "sessions.rs", 2)),
        tr("Restore From Backup"),
    )
    .id(egui::Id::new("af2-restore-backup"))
    .open(&mut open)
    .collapsible(false)
    .resizable(false)
    .show(ctx, |ui| {
        ui.label(tr!(
            "Backups of “{0}”, newest first. The one you pick opens as a new session that hasn't been saved; “{0}” itself is not changed.",
            file_name(&file)
        ));
        ui.add_space(6.0);
        if list.is_empty() {
            ui.label(
                egui::RichText::new(tr(
                    "No backups of this session yet. One is made each time the session is saved over, while Settings > Autosave > Backups is on.",
                ))
                .weak(),
            );
        } else {
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    egui::Grid::new("af2-restore-list")
                        .num_columns(3)
                        .spacing([18.0, 6.0])
                        .striped(true)
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(tr("Saved over (UTC)")).strong());
                            ui.label(egui::RichText::new(tr("Size")).strong());
                            ui.label("");
                            ui.end_row();
                            for b in &list {
                                ui.label(stamp_shown(&b.stamp))
                                    .on_hover_text(b.path.display().to_string());
                                let size = size_shown(b.size);
                                if b.pack {
                                    ui.label(size).on_hover_text(tr(
                                        "The session part only: its audio comes from the session file, or from the media kept beside the backups",
                                    ));
                                } else {
                                    ui.label(size);
                                }
                                if ui.button(tr("Open")).clicked() {
                                    pick = Some(b.path.clone());
                                }
                                ui.end_row();
                            }
                        });
                });
        }
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button(tr("Show Backups Folder")).clicked() {
                let dir = backups_dir(&file);
                if dir.is_dir() {
                    reveal_dir(&dir);
                } else {
                    reveal(&file);
                }
            }
            if ui.button(tr("Close")).clicked() {
                close = true;
            }
        });
    });
    if let Some(p) = pick {
        st.restore_backup(&p);
    } else if open && !close {
        st.sessions.restore = Some((file, list));
    }
}

/// The recovery offer at startup, and Session Properties.
pub fn windows(ctx: &egui::Context, st: &mut State) {
    if !st.sessions.recovery.is_empty() {
        let mut act: Option<(usize, bool)> = None;
        crate::ui::popup(
            ctx,
            egui::Id::new(("af2-popup", "sessions.rs", 0)),
            "Recover Unsaved Sessions",
        )
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.label(tr(
                "AudiForm 2 did not close normally last time. These sessions had unsaved changes:",
            ));
            ui.add_space(6.0);
            for (i, r) in st.sessions.recovery.iter().enumerate() {
                ui.horizontal(|ui| {
                    let name = r
                        .note
                        .as_ref()
                        .map_or("Autosave (earlier version)".to_string(), |n| n.name.clone());
                    let saved = std::fs::metadata(&r.file)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| stamp(d.as_secs() as i64))
                        .unwrap_or_default();
                    let where_ = r
                        .note
                        .as_ref()
                        .and_then(|n| n.path.as_ref())
                        .map_or("never saved".to_string(), |p| p.display().to_string());
                    ui.label(egui::RichText::new(name).strong())
                        .on_hover_text(format!("{where_}\nCopy written {saved} UTC"));
                    if ui.button(tr("Recover")).clicked() {
                        act = Some((i, true));
                    }
                    if ui.button(tr("Discard")).clicked() {
                        act = Some((i, false));
                    }
                });
            }
        });
        if let Some((i, keep)) = act {
            let r = st.sessions.recovery.remove(i);
            if keep {
                st.recover(&r);
            } else {
                discard_recovery(&r);
            }
        }
    }
    restore_window(ctx, st);
    if let Some(mut d) = st.sessions.props.take() {
        let mut open = true;
        let mut done = false;
        let mut cancel = false;
        let now = st.storage();
        let mut storage = st.sessions.props_storage.unwrap_or(now);
        crate::ui::popup(
            ctx,
            egui::Id::new(("af2-popup", "sessions.rs", 1)),
            "Session Properties",
        )
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            let s = &st.session;
            egui::Grid::new("af2-session-props")
                .num_columns(2)
                .spacing([16.0, 6.0])
                .show(ui, |ui| {
                    ui.label(tr("Name"));
                    ui.text_edit_singleline(&mut d.name);
                    ui.end_row();
                    ui.label(tr("Sample rate"));
                    egui::ComboBox::from_id_salt("af2-props-rate")
                        .selected_text(format!("{} Hz", d.rate))
                        .show_ui(ui, |ui| {
                            for r in [
                                22_050, 32_000, 44_100, 48_000, 64_000, 88_200, 96_000, 176_400,
                                192_000,
                            ] {
                                ui.selectable_value(&mut d.rate, r, format!("{r} Hz"));
                            }
                        });
                    ui.end_row();
                    let depth = st
                        .session_base
                        .as_ref()
                        .and_then(|b| b["bit_depth"].as_u64())
                        .unwrap_or(32);
                    ui.label(tr("Bit depth"));
                    ui.label(format!("{depth}-bit"));
                    ui.end_row();
                    let clips: usize = s.tracks.iter().map(|t| t.clips.len() + t.midi.len()).sum();
                    let used: std::collections::HashSet<MediaId> = s
                        .tracks
                        .iter()
                        .flat_map(|t| t.clips.iter().map(|c| c.media))
                        .collect();
                    for (k, v) in [
                        ("Tracks", s.tracks.len().to_string()),
                        ("Clips", clips.to_string()),
                        ("Files used", used.len().to_string()),
                        ("Markers", s.markers.len().to_string()),
                        ("Length", af2_core::time::format_time(s.duration())),
                    ] {
                        ui.label(k);
                        ui.label(v);
                        ui.end_row();
                    }
                    ui.label(tr("File"));
                    ui.label(
                        st.session_path
                            .as_ref()
                            .map_or("Not saved yet".into(), |p| p.display().to_string()),
                    );
                    ui.end_row();
                    let saved = st
                        .session_path
                        .as_ref()
                        .and_then(|p| std::fs::metadata(p).ok())
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map_or("Never".into(), |t| {
                            format!("{} UTC", stamp(t.as_secs() as i64))
                        });
                    ui.label(tr("Saved"));
                    ui.label(if st.session_dirty {
                        format!("{saved} (changed since)")
                    } else {
                        saved
                    });
                    ui.end_row();
                    ui.label(tr("Audio"));
                    ui.vertical(|ui| {
                        ui.radio_value(
                            &mut storage,
                            Storage::Folder,
                            "Audio files in the session's folder (.audfrm)",
                        )
                        .on_hover_text(tr("The session file sits beside an Audio folder holding its recordings and imported files. Audiform 1 opens it too."));
                        ui.radio_value(
                            &mut storage,
                            Storage::OneFile,
                            "Everything in one session file (.audpack)",
                        )
                        .on_hover_text(tr("The recordings and imported files go inside the session file, so one file holds the whole session. Audiform 1 can't open it."));
                        if storage != now {
                            if let Some(p) = st.session_path.as_deref() {
                                let to = switched_path(p, storage);
                                ui.label(
                                    egui::RichText::new(format!(
                                        "The audio moves at the next save, to {}.",
                                        file_name(&to)
                                    ))
                                    .small(),
                                );
                            }
                        }
                    });
                    ui.end_row();
                });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("OK").clicked() {
                    done = true;
                }
                if ui.button(tr("Cancel")).clicked() {
                    cancel = true;
                }
            });
        });
        if done {
            st.apply_props(&d);
            if storage != now {
                st.set_storage(storage);
            }
            st.sessions.props_storage = None;
        } else if open && !cancel {
            st.sessions.props = Some(d);
            st.sessions.props_storage = Some(storage);
        } else {
            st.sessions.props_storage = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lanes(p: &[Placement]) -> Vec<Lane> {
        p.iter().map(|p| p.lane).collect()
    }

    #[test]
    fn several_files_go_one_per_track_from_the_drop_time() {
        // Tracks: audio, audio, bus, audio. Drop three on track 0 at 5 s.
        let audio = [true, true, false, true];
        let p = layout_drop(&[10.0, 20.0, 30.0], &audio, Some(0), 5.0, false);
        assert_eq!(lanes(&p), [Lane::Track(0), Lane::Track(1), Lane::Track(3)]);
        assert!(p.iter().all(|p| p.start == 5.0));
        // More files than audio tracks below: new tracks after them.
        let p = layout_drop(&[1.0; 5], &audio, Some(1), 0.0, false);
        assert_eq!(
            lanes(&p),
            [
                Lane::Track(1),
                Lane::Track(3),
                Lane::New(0),
                Lane::New(1),
                Lane::New(2)
            ]
        );
        // Tracks above the drop are never used.
        let p = layout_drop(&[1.0, 1.0], &audio, Some(3), 2.0, false);
        assert_eq!(lanes(&p), [Lane::Track(3), Lane::New(0)]);
    }

    #[test]
    fn alt_puts_them_one_after_another_on_one_track() {
        let audio = [true, true];
        let p = layout_drop(&[10.0, 20.0, 30.0], &audio, Some(1), 5.0, true);
        assert_eq!(lanes(&p), [Lane::Track(1); 3]);
        let starts: Vec<f64> = p.iter().map(|p| p.start).collect();
        assert_eq!(starts, [5.0, 15.0, 35.0]);
        // Below the last track: one new track.
        let p = layout_drop(&[1.0, 2.0], &audio, None, 0.0, true);
        assert_eq!(lanes(&p), [Lane::New(0); 2]);
        assert_eq!(p[1].start, 1.0);
    }

    #[test]
    fn a_drop_below_the_tracks_or_on_a_bus_makes_new_tracks() {
        let audio = [true, false];
        let p = layout_drop(&[1.0, 1.0], &audio, None, 3.0, false);
        assert_eq!(lanes(&p), [Lane::New(0), Lane::New(1)]);
        let p = layout_drop(&[1.0, 1.0], &audio, Some(1), 3.0, false);
        assert_eq!(lanes(&p), [Lane::New(0), Lane::New(1)]);
        let p = layout_drop(&[1.0, 1.0], &audio, Some(1), 3.0, true);
        assert_eq!(lanes(&p), [Lane::New(0), Lane::New(0)]);
        // One file, either way, lands at the drop point.
        for alt in [false, true] {
            let p = layout_drop(&[4.0], &[true], Some(0), -2.0, alt);
            assert_eq!(
                p,
                [Placement {
                    lane: Lane::Track(0),
                    start: 0.0
                }]
            );
        }
        assert!(layout_drop(&[], &audio, Some(0), 0.0, false).is_empty());
    }

    #[test]
    fn session_files_take_the_first_lanes_and_audio_follows() {
        // Tracks: audio, bus, audio, audio. Two sessions dropped on track 0.
        let audio = [true, false, true, true];
        let (s, next) = split_drop(2, &audio, Some(0));
        assert_eq!(s, [Lane::Track(0), Lane::Track(2)]);
        assert_eq!(next, Some(3), "audio starts on the next audio track");
        // Sessions use up the tracks: the audio goes on new tracks.
        let (s, next) = split_drop(3, &audio, Some(2));
        assert_eq!(s, [Lane::Track(2), Lane::Track(3), Lane::New(0)]);
        assert_eq!(next, None);
        // No sessions: the audio lands where it always did.
        assert_eq!(split_drop(0, &audio, Some(2)), (vec![], Some(2)));
        assert_eq!(split_drop(0, &audio, Some(1)), (vec![], None));
        // Together the lanes are the ones the whole drop would get.
        let all = layout_drop(&[1.0; 4], &audio, Some(0), 0.0, false);
        let (s, next) = split_drop(1, &audio, Some(0));
        let rest = layout_drop(&[1.0; 3], &audio, next, 0.0, false);
        assert_eq!(lanes(&all)[..1], s[..]);
        assert_eq!(lanes(&all)[1..], lanes(&rest)[..]);
    }

    #[test]
    fn midi_files_go_on_midi_tracks_and_several_parts_on_new_ones() {
        let flat = |v: Vec<Vec<Placement>>| -> Vec<Lane> {
            v.iter().flatten().map(|p| p.lane).collect()
        };
        // Tracks: MIDI, audio, MIDI.
        let midi = [true, false, true];
        let (one, three) = ((1, 8.0), (3, 8.0));
        let at = |files: &[(usize, f64)], target, alt| layout_midi(files, &midi, target, 4.0, alt);
        assert_eq!(flat(at(&[one], Some(0), false)), [Lane::Track(0)]);
        // On an audio track or below them all: a new one.
        assert_eq!(flat(at(&[one], Some(1), false)), [Lane::New(0)]);
        assert_eq!(flat(at(&[one], None, false)), [Lane::New(0)]);
        // Several parts: new tracks, even on a MIDI track.
        let new = [Lane::New(0), Lane::New(1), Lane::New(2)];
        assert_eq!(flat(at(&[three], Some(0), false)), new);
        // New tracks are numbered in the files' order.
        let v = at(&[one, three, one, one], Some(2), false);
        assert_eq!(flat(v)[1..], [new[0], new[1], new[2], Lane::New(3), Lane::New(4)]);
        // Alt: one after another on one track.
        let v = at(&[one, one], None, true);
        assert_eq!((v[1][0].lane, v[1][0].start), (Lane::New(0), 12.0));
    }

    #[test]
    fn insert_as_tracks_puts_each_on_a_new_track_at_the_start() {
        let p = layout_as_tracks(3);
        assert_eq!(lanes(&p), [Lane::New(0), Lane::New(1), Lane::New(2)]);
        assert!(p.iter().all(|p| p.start == 0.0));
    }

    #[test]
    fn drops_near_the_start_land_on_it() {
        // 100 px a second, 6 px snap: within 18 px (0.18 s) goes to 0.
        assert_eq!(snap_drop_start(0.15, 100.0, 6.0), 0.0);
        assert_eq!(snap_drop_start(0.5, 100.0, 6.0), 0.5);
    }

    #[test]
    fn speaker_numbers_come_off_track_names() {
        assert_eq!(strip_speaker_number("1-name.flac"), "name");
        assert_eq!(strip_speaker_number("02 - Guest Two.wav"), "Guest Two");
        assert_eq!(strip_speaker_number("3_host.mp3"), "host");
        assert_eq!(strip_speaker_number("12. Intro.wav"), "Intro");
        // Not a speaker number.
        assert_eq!(
            strip_speaker_number("2026-11-19 call.wav"),
            "2026-11-19 call"
        );
        assert_eq!(strip_speaker_number("1984.wav"), "1984");
        assert_eq!(strip_speaker_number("7.wav"), "7");
        assert_eq!(strip_speaker_number("3-.wav"), "3-");
        assert_eq!(strip_speaker_number("voice.wav"), "voice");
        assert_eq!(strip_speaker_number("4track"), "4track");
    }

    #[test]
    fn natural_order_counts_numbers() {
        let mut v = vec!["10-b.wav", "outro.wav", "2-a.wav", "1-c.wav", "Intro.wav"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            v,
            ["1-c.wav", "2-a.wav", "10-b.wav", "Intro.wav", "outro.wav"]
        );
        assert_eq!(
            natural_cmp("track 02", "track 2"),
            std::cmp::Ordering::Greater
        );
    }

    #[test]
    fn recent_sessions_are_newest_first_once_and_ten_at_most() {
        let mut list = Vec::new();
        for i in 0..12 {
            push_recent(&mut list, Path::new(&format!("s{i}.audfrm")));
        }
        assert_eq!(list.len(), RECENT_MAX);
        assert_eq!(list[0], PathBuf::from("s11.audfrm"));
        assert_eq!(list[9], PathBuf::from("s2.audfrm"));
        // Opening one again moves it to the top without a duplicate.
        push_recent(&mut list, Path::new("s5.audfrm"));
        assert_eq!(list[0], PathBuf::from("s5.audfrm"));
        assert_eq!(list.len(), RECENT_MAX);
        assert_eq!(list.iter().filter(|p| p.ends_with("s5.audfrm")).count(), 1);
        assert_eq!(list[1], PathBuf::from("s11.audfrm"));
    }

    #[cfg(windows)]
    #[test]
    fn recent_paths_ignore_case_on_windows() {
        let mut list = vec![PathBuf::from(r"C:\Shows\Ep1.audfrm")];
        push_recent(&mut list, Path::new(r"c:\shows\EP1.audfrm"));
        assert_eq!(list.len(), 1);
    }

    #[test]
    fn stamps_are_utc_dates_that_sort() {
        assert_eq!(stamp(0), "1970-01-01 00-00-00");
        // 2026-11-19 14:03:22 UTC.
        assert_eq!(stamp(1_795_097_002), "2026-11-19 14-03-22");
        assert_eq!(stamp(951_782_400), "2000-02-29 00-00-00");
    }

    #[test]
    fn backups_keep_the_newest_and_touch_nothing_else() {
        let stem = "Show";
        let mut names: Vec<String> = (0..6)
            .map(|i| backup_name(stem, 1_795_097_002 + i * 60))
            .collect();
        names.push("Show notes.txt".into());
        names.push("Show.audfrm".into());
        names.push("Other 2026-11-19 14-03-22.audfrm".into());
        names.push("Show 2026-11-19 14-03-22 copy.audfrm".into());
        names.reverse();
        let gone = backups_to_prune(&names, stem, 4);
        assert_eq!(
            gone,
            [
                backup_name(stem, 1_795_097_002),
                backup_name(stem, 1_795_097_002 + 60)
            ]
        );
        assert!(backups_to_prune(&names, stem, 10).is_empty());
        // Keep at least one.
        assert_eq!(backups_to_prune(&names, stem, 0).len(), 5);
        assert_eq!(
            backup_stamp("Show 2026-11-19 14-03-22.audfrm", "Show"),
            Some("2026-11-19 14-03-22")
        );
        assert_eq!(
            backup_stamp("Show 2026-11-19 14-03-2x.audfrm", "Show"),
            None
        );
    }

    #[test]
    fn the_copy_before_converting_never_overwrites_an_earlier_one() {
        let dir = std::env::temp_dir().join(format!("af2-original-{}", new_key()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Show.sesx");
        std::fs::write(&file, "<sesx/>").unwrap();
        let first = backup_path(&file);
        assert_eq!(first, dir.join("Show (original).sesx"));
        std::fs::write(&first, "earlier").unwrap();
        assert_eq!(backup_path(&file), dir.join("Show (original 2).sesx"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_session_with_nothing_to_convert_opens_without_asking() {
        // AudiForm 2's own .audfrm (every effect runs here): no question.
        let mut s = af2_core::Session::new("s", 48_000, 0);
        let t = s.add_track_of(af2_core::TrackKind::Audio);
        s.track_mut(t)
            .unwrap()
            .chain
            .push(crate::rack::new_slot("af.dynamics"));
        let notes = convert_foreign(Path::new("/nowhere/Mine.audfrm"), &mut s);
        assert!(matches!(notes, Ok(ref n) if n.is_empty()));
        // A .sesx with no effects: nothing to ask either.
        let mut empty = af2_core::Session::new("s", 48_000, 0);
        let notes = convert_foreign(Path::new("/nowhere/Show.sesx"), &mut empty);
        assert!(matches!(notes, Ok(ref n) if n.is_empty()));
    }

    #[test]
    fn backing_up_rotates_on_disk() {
        let dir = std::env::temp_dir().join(format!("af2-backup-{}", new_key()));
        std::fs::create_dir_all(dir.join("Backups")).unwrap();
        let file = dir.join("Ep.audfrm");
        std::fs::write(&file, "{}").unwrap();
        for i in 0..5 {
            let old = dir.join("Backups").join(backup_name("Ep", 1_000_000 + i));
            std::fs::write(old, "old").unwrap();
        }
        std::fs::write(dir.join("Backups").join("keep me.txt"), "x").unwrap();
        back_up(&file, 3).unwrap();
        let mut left: Vec<String> = std::fs::read_dir(dir.join("Backups"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        left.sort();
        assert_eq!(left.len(), 4, "{left:?}");
        assert!(left.contains(&"keep me.txt".to_string()));
        assert!(!left.contains(&backup_name("Ep", 1_000_000)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn copies_are_found_again_or_numbered() {
        let dir = std::env::temp_dir().join(format!("af2-copy-{}", new_key()));
        let (a, b, media) = (dir.join("a"), dir.join("b"), dir.join("show").join("Audio"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("voice.wav"), b"first").unwrap();
        std::fs::write(b.join("voice.wav"), b"other").unwrap();
        let c1 = copy_in(&a.join("voice.wav"), &media).unwrap();
        assert_eq!(c1, media.join("voice.wav"));
        // The same file again: the copy made before.
        assert_eq!(copy_in(&a.join("voice.wav"), &media).unwrap(), c1);
        // A different file with the same name: a numbered copy.
        let c2 = copy_in(&b.join("voice.wav"), &media).unwrap();
        assert_eq!(c2, media.join("voice (2).wav"));
        assert_eq!(std::fs::read(&c2).unwrap(), b"other");
        // Already in the session folder: left where it is.
        let to = CopyTo {
            session_dir: dir.join("show"),
            media_dir: media.clone(),
        };
        assert_eq!(to.place(&c2).unwrap(), c2);
        assert!(!std::fs::read_dir(&media)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().ends_with(".part")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folders_expand_to_their_audio_in_order() {
        let dir = std::env::temp_dir().join(format!("af2-expand-{}", new_key()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for n in [
            "10-c.wav",
            "2-b.flac",
            "1-a.mp3",
            "notes.txt",
            "song.MID",
            "sub/tune.midi",
            "sub/x.wav",
            "show.audfrm",
        ] {
            std::fs::write(dir.join(n), b"").unwrap();
        }
        let found = expand_paths(std::slice::from_ref(&dir));
        let names = |v: &[PathBuf]| -> Vec<String> { v.iter().map(|p| file_name(p)).collect() };
        assert_eq!(names(&found.audio), ["1-a.mp3", "2-b.flac", "10-c.wav", "x.wav"]);
        assert_eq!(names(&found.midi), ["song.MID", "tune.midi"]);
        assert_eq!(found.sessions.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn locks_go_stale() {
        assert!(lock_fresh(1000, 1100));
        assert!(!lock_fresh(1000, 1000 + LOCK_STALE_SECS));
    }

    #[test]
    fn numbered_names() {
        assert_eq!(numbered("voice.wav", 2), "voice (2).wav");
        assert_eq!(numbered("README", 3), "README (3)");
    }
}

/// "Untitled Session", or "Untitled Session 2", 3… when that is taken.
pub fn untitled_name(taken: &[String]) -> String {
    let base = "Untitled Session";
    if !taken.iter().any(|t| t == base) {
        return base.into();
    }
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|n| !taken.contains(n))
        .unwrap()
}

#[cfg(test)]
mod untitled_tests {
    #[test]
    fn new_sessions_get_free_names() {
        assert_eq!(super::untitled_name(&[]), "Untitled Session");
        let t = vec![
            "Untitled Session".to_string(),
            "Untitled Session 2".to_string(),
        ];
        assert_eq!(super::untitled_name(&t), "Untitled Session 3");
    }
}

#[cfg(test)]
mod unsaved_media_tests {
    use crate::state::State;
    use af2_core::AudioBuffer;

    fn tone(frames: usize) -> AudioBuffer {
        let mut b = AudioBuffer::new(48_000, 2, frames);
        for ch in &mut b.channels {
            for (i, s) in ch.iter_mut().enumerate() {
                *s = (i as f32 * 0.01).sin() * 0.5;
            }
        }
        b
    }

    /// A take on a track with no file of its own, saved with the session
    /// at `bits`: the new file's extension, and that it opens again.
    fn save_with_take(bits: u16, test: &str) -> String {
        let dir = crate::feature_tests::folder(test);
        let mut st = State::new();
        st.prefs.backups = false;
        // Even with Session Media set to leave files where they are.
        st.prefs.media_policy = super::MediaPolicy::Leave;
        st.session.bit_depth = bits;
        st.session.rate = 48_000;
        let t = st.add_track_kind(af2_core::TrackKind::Audio);
        let doc = st.add_doc("Recording 1".into(), None, tone(4_800));
        st.place_doc(doc, t, 0.0);
        let path = dir.join("Take.audfrm");
        st.save_session_to(path.clone());
        let media = st.session.media[0]
            .path
            .clone()
            .expect("the take got a file");
        assert!(media.is_file(), "{media:?}");
        assert!(
            media.starts_with(dir.join("Audio")),
            "in the media folder: {media:?}"
        );
        assert_eq!(
            st.doc_by_id(doc).unwrap().path.as_deref(),
            Some(media.as_path())
        );
        // The saved session points at it, and it reads back.
        let text = std::fs::read_to_string(&path).unwrap();
        let imp = af2_interop::audfrm::import(&text, &dir).unwrap();
        let back = imp.session.media[0].path.clone().unwrap();
        assert!(
            crate::sessions::same_path(&back, &media),
            "{back:?} vs {media:?}"
        );
        let buf = af2_io::decode_file(&back).unwrap();
        assert_eq!(buf.frames(), 4_800);
        assert_eq!(buf.num_channels(), 2);
        // Saving again writes nothing more.
        assert_eq!(st.write_unsaved_media(&path), 0);
        let ext = media.extension().unwrap().to_string_lossy().to_string();
        let _ = std::fs::remove_dir_all(&dir);
        ext
    }

    #[test]
    fn saving_a_session_writes_new_audio_into_its_media_folder() {
        crate::feature_tests::with_data_file("prefs.json", || {
            assert_eq!(save_with_take(24, "unsaved-media-24"), "flac");
            assert_eq!(save_with_take(16, "unsaved-media-16"), "flac");
            assert_eq!(save_with_take(32, "unsaved-media-32"), "wav");
        });
    }
}

#[cfg(test)]
mod storage_tests {
    use super::*;
    use af2_core::AudioBuffer;

    fn tone(frames: usize, ch: usize) -> AudioBuffer {
        let mut b = AudioBuffer::new(48_000, ch, frames);
        for (c, chan) in b.channels.iter_mut().enumerate() {
            for (i, s) in chan.iter_mut().enumerate() {
                *s = ((i as f32 * 0.01) + c as f32).sin() * 0.5;
            }
        }
        b
    }

    fn wait(st: &mut State) {
        for _ in 0..4000 {
            st.poll_jobs();
            if st.jobs.is_empty() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the session's audio never loaded");
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        v.sort();
        v
    }

    /// A session with a take that has no file and an imported WAV that
    /// lives outside the session's folder.
    fn session(dir: &Path) -> (State, PathBuf) {
        let mut st = State::new();
        st.prefs.backups = false;
        st.session.rate = 48_000;
        st.session.bit_depth = 24;
        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let wav = elsewhere.join("guest.wav");
        af2_io::write_wav(&wav, &tone(9_600, 1), af2_io::WavFormat::Float32).unwrap();
        let t1 = st.add_track_kind(TrackKind::Audio);
        let t2 = st.add_track_kind(TrackKind::Audio);
        let take = st.add_doc("Recording 1".into(), None, tone(4_800, 2));
        st.place_doc(take, t1, 0.0);
        let imported = st.add_doc("guest.wav".into(), Some(wav.clone()), tone(9_600, 1));
        st.place_doc(imported, t2, 0.5);
        (st, wav)
    }

    /// Frames and channels of each media item's loaded audio, by name.
    fn loaded(st: &State) -> Vec<(String, usize, usize)> {
        let mut v: Vec<(String, usize, usize)> = st
            .session
            .media
            .iter()
            .filter_map(|m| {
                let b = st.media_buffer(m.id)?;
                Some((
                    Path::new(&m.name)
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    b.frames(),
                    b.num_channels(),
                ))
            })
            .collect();
        v.sort();
        v
    }

    #[test]
    fn new_sessions_go_by_the_setting_unless_set_themselves() {
        assert_eq!(StoragePref::Folder.for_new(None), Storage::Folder);
        assert_eq!(StoragePref::OneFile.for_new(None), Storage::OneFile);
        // Set for the session itself (Session Properties): that.
        assert_eq!(
            StoragePref::Folder.for_new(Some(Storage::OneFile)),
            Storage::OneFile
        );
        assert_eq!(
            StoragePref::OneFile.for_new(Some(Storage::Folder)),
            Storage::Folder
        );
    }

    #[test]
    fn old_storage_prefs_migrate_ask_and_unset_to_the_folder() {
        let load = |v: &str| -> StoragePref {
            let p: crate::settings::Prefs =
                serde_json::from_str(&format!(r#"{{"session_storage":"{v}"}}"#)).unwrap();
            p.session_storage
        };
        // "Ask every time" and "not chosen yet" are gone: the folder.
        assert_eq!(load("Ask"), StoragePref::Folder);
        assert_eq!(load("Unset"), StoragePref::Folder);
        // A real choice is kept.
        assert_eq!(load("OneFile"), StoragePref::OneFile);
        assert_eq!(load("Folder"), StoragePref::Folder);
        // Prefs from before the setting existed: the folder.
        let p: crate::settings::Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(p.session_storage, StoragePref::Folder);
        // And it saves back as the new name.
        let back = serde_json::to_value(&p).unwrap();
        assert_eq!(back["session_storage"], "Folder");
    }

    #[test]
    fn switching_names_the_other_kind_of_file_and_never_overwrites() {
        let dir = crate::feature_tests::folder("storage-switch-names");
        let f = dir.join("Show.audfrm");
        assert_eq!(switched_path(&f, Storage::Folder), f);
        assert_eq!(
            switched_path(&f, Storage::OneFile),
            dir.join("Show.audpack")
        );
        std::fs::write(dir.join("Show.audpack"), b"other").unwrap();
        assert_eq!(
            switched_path(&f, Storage::OneFile),
            dir.join("Show (2).audpack")
        );
        let dump = dir.join("Show.af2");
        assert_eq!(switched_path(&dump, Storage::OneFile), dump);
        assert_eq!(
            Storage::of_path(Path::new("x.AUDPACK")),
            Some(Storage::OneFile)
        );
        assert_eq!(
            Storage::of_path(Path::new("x.altaudio")),
            Some(Storage::Folder)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_one_file_session_saves_opens_and_saves_again() {
        crate::feature_tests::with_data_file("recent-sessions.json", || {
            let dir = crate::feature_tests::folder("storage-pack-round-trip");
            let (mut st, wav) = session(&dir);
            let show = dir.join("show");
            std::fs::create_dir_all(&show).unwrap();
            let path = show.join("Show.audpack");
            st.save_session_to(path.clone());
            assert!(!st.session_dirty, "saved");
            assert_eq!(names(&show), ["Show.audpack"], "nothing beside the file");
            assert!(wav.is_file(), "the original is left alone");
            let cache = st.sessions.cache.clone().expect("unpacked folder");
            assert!(inside(&cache, &cache_root()));
            assert_eq!(st.storage(), Storage::OneFile);
            let before = loaded(&st);
            assert_eq!(before.len(), 2);
            // The document inside names members, not this computer's paths.
            let text = pack::read(&path, &dir.join("peek")).unwrap();
            assert!(!text.contains("elsewhere"), "{text}");
            assert!(
                text.contains("\"relative_path\": \"Audio/guest.wav\""),
                "{text}"
            );
            // Closing removes the unpacked folder.
            assert!(st.close_front());
            assert!(!cache.exists(), "the unpacked folder is gone");

            // Opened again, in a fresh app: the audio plays from a folder of
            // its own under the data folder.
            let mut st = State::new();
            st.prefs.backups = false;
            st.open_session(&path);
            wait(&mut st);
            assert_eq!(st.session_path.as_deref(), Some(path.as_path()));
            let cache = st.sessions.cache.clone().expect("unpacked");
            assert_eq!(loaded(&st), before, "every file is back, the same length");
            for m in &st.session.media {
                assert!(inside(m.path.as_ref().unwrap(), &cache), "{:?}", m.path);
            }
            assert_eq!(names(&show), ["Show.audpack"]);
            // An edit, and Ctrl+S: the file is rewritten in place.
            let t = st.add_track_kind(TrackKind::Audio);
            let more = st.add_doc("Recording 2".into(), None, tone(2_400, 2));
            st.place_doc(more, t, 1.0);
            assert!(st.save_front(false));
            assert_eq!(names(&show), ["Show.audpack"]);
            let peek = dir.join("peek2");
            let text = pack::read(&path, &peek).unwrap();
            let back = af2_interop::audfrm::import(&text, &peek).unwrap();
            assert_eq!(back.session.media.len(), 3);
            for m in &back.session.media {
                assert!(m.path.as_ref().unwrap().is_file(), "{:?}", m.path);
            }
            assert!(st.close_front());
            assert!(!cache.exists());
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn a_folder_session_still_saves_as_audiform_1_reads_it() {
        crate::feature_tests::with_data_file("recent-sessions.json", || {
            let dir = crate::feature_tests::folder("storage-folder-round-trip");
            let (mut st, _) = session(&dir);
            let path = dir.join("Show.audfrm");
            st.save_session_to(path.clone());
            assert!(st.sessions.cache.is_none());
            assert_eq!(st.storage(), Storage::Folder);
            // Plain JSON beside its Audio folder.
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.trim_start().starts_with('{'));
            // The take is written there; the WAV, already inside the
            // session's folder, stays where it is.
            assert_eq!(names(&dir.join("Audio")), ["Recording 1.flac"]);
            let before = loaded(&st);
            assert!(st.close_front());
            let mut st = State::new();
            st.open_session(&path);
            wait(&mut st);
            assert_eq!(loaded(&st), before);
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn a_session_switches_either_way_at_its_next_save() {
        crate::feature_tests::with_data_files(&["prefs.json", "recent-sessions.json"], || {
            let dir = crate::feature_tests::folder("storage-switching");
            let (mut st, _) = session(&dir);
            let folder_file = dir.join("Show.audfrm");
            st.save_session_to(folder_file.clone());
            let before = loaded(&st);
            // To one file: changed now, moved at the next save.
            st.set_storage(Storage::OneFile);
            assert!(st.session_dirty);
            assert_eq!(st.storage(), Storage::OneFile);
            assert!(st.save_front(false));
            let pack_file = dir.join("Show.audpack");
            assert_eq!(st.session_path.as_deref(), Some(pack_file.as_path()));
            assert!(folder_file.is_file(), "the old file is left as it was");
            let cache = st.sessions.cache.clone().expect("unpacked");
            for m in &st.session.media {
                assert!(inside(m.path.as_ref().unwrap(), &cache));
            }
            let text = pack::read(&pack_file, &dir.join("peek")).unwrap();
            let back = af2_interop::audfrm::import(&text, &dir.join("peek")).unwrap();
            assert_eq!(back.session.media.len(), 2);
            // Switching back and forth before saving changes nothing.
            st.set_storage(Storage::Folder);
            st.set_storage(Storage::OneFile);
            assert_eq!(st.sessions.storage, None);
            // Back to a folder: Show.audfrm is taken, so "Show (2)".
            st.set_storage(Storage::Folder);
            assert!(st.save_front(false));
            let again = dir.join("Show (2).audfrm");
            assert_eq!(st.session_path.as_deref(), Some(again.as_path()));
            assert!(st.sessions.cache.is_none());
            assert!(!cache.exists(), "the unpacked folder went with the switch");
            for m in &st.session.media {
                let p = m.path.as_ref().unwrap();
                assert!(inside(p, &dir.join("Audio")), "{p:?}");
                assert!(p.is_file());
            }
            assert_eq!(loaded(&st), before, "the audio is still loaded");
            assert!(st.close_front());
            let mut st = State::new();
            st.open_session(&again);
            wait(&mut st);
            assert_eq!(loaded(&st), before);
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn unpacked_folders_of_finished_runs_are_swept_unless_a_recovery_needs_them() {
        // A root of its own: other tests' apps sweep the real one.
        let root = std::env::temp_dir().join(format!("af2-sweep-{}", new_key()));
        let stale = root.join("00000000deadbeef");
        let kept = root.join("00000000feedface");
        let mine = root.join("00000000abcdabcd");
        std::fs::create_dir_all(&mine).unwrap();
        write_owner(&mine, None);
        for d in [&stale, &kept] {
            std::fs::create_dir_all(d).unwrap();
            // A process that is long gone.
            std::fs::write(
                d.join(OWNER),
                serde_json::json!({"pid": 4_000_000_000u32, "pack": null}).to_string(),
            )
            .unwrap();
        }
        let r = Recoverable {
            file: PathBuf::from("x.audfrm"),
            note: Some(AutosaveNote {
                key: 1,
                name: "x".into(),
                path: None,
                pid: 4_000_000_000,
                cache: Some(kept.clone()),
            }),
        };
        sweep_caches_in(&root, &[r]);
        assert!(!stale.exists());
        assert!(kept.exists());
        assert!(mine.exists(), "this run's own stays");
        let _ = std::fs::remove_dir_all(&root);
        let mine = new_cache(None).unwrap();
        assert!(inside(&mine, &cache_root()));
        drop_cache(&mine);
        assert!(!mine.exists());
        // Never anything outside the unpacked folders.
        let outside = std::env::temp_dir().join(format!("af2-keep-{}", new_key()));
        std::fs::create_dir_all(&outside).unwrap();
        drop_cache(&outside);
        assert!(outside.exists());
        let _ = std::fs::remove_dir_all(&outside);
    }

    // ------------------------------------------------------------ backups

    fn at(secs: i64) {
        BACKUP_CLOCK.with(|c| c.set(Some(secs)));
    }

    const T0: i64 = 1_800_000_000;

    #[test]
    fn backups_are_on_by_default_and_come_on_once_for_an_older_prefs_file() {
        let p = crate::settings::Prefs::default();
        assert!(p.backups && p.backups_on_once);
        // A prefs file from before (its "off" was usually Audiform 1's
        // default, carried over): on, once.
        let mut old: crate::settings::Prefs =
            serde_json::from_str(r#"{"backups": false, "backups_keep": 5}"#).unwrap();
        assert!(!old.backups && !old.backups_on_once);
        old.carry_backups_on();
        assert!(old.backups && old.backups_on_once);
        assert_eq!(old.backups_keep, 5, "the count chosen is kept");
        // Turned off after that: it stays off.
        old.backups = false;
        let mut again: crate::settings::Prefs =
            serde_json::from_str(&serde_json::to_string(&old).unwrap()).unwrap();
        again.carry_backups_on();
        assert!(!again.backups);
    }

    #[test]
    fn folder_session_backups_rotate_keep_the_newest_and_restore_as_new() {
        crate::feature_tests::with_data_files(&["prefs.json", "recent-sessions.json"], || {
            let dir = crate::feature_tests::folder("backups-folder-rotate");
            let (mut st, _) = session(&dir);
            st.prefs.backups = true;
            st.prefs.backups_keep = 3;
            let path = dir.join("Show.audfrm");
            for i in 0..5 {
                at(T0 + i * 60);
                st.session.markers = vec![af2_core::session::Marker {
                    name: format!("v{i}"),
                    time: 1.0,
                    length: 0.0,
                    kind: Default::default(),
                    ext_id: None,
                }];
                st.session_dirty = true;
                st.save_session_to(path.clone());
                assert!(!st.session_dirty);
            }
            // Four saves wrote over the file; the newest three are kept.
            let list = list_backups(&path);
            assert_eq!(list.len(), 3, "{list:?}");
            assert_eq!(list[0].stamp, stamp(T0 + 4 * 60), "newest first");
            assert_eq!(list[2].stamp, stamp(T0 + 2 * 60));
            assert!(list.iter().all(|b| !b.pack && b.size > 0));
            assert!(std::fs::read_to_string(&list[0].path)
                .unwrap()
                .contains("\"v3\""));
            // Restored: a new session that has never been saved, the file
            // it came from left alone.
            let before = std::fs::read(&path).unwrap();
            st.restore_backup(&list[2].path);
            wait(&mut st);
            assert!(st.session_path.is_none() && st.session_dirty);
            assert_eq!(st.storage(), Storage::Folder);
            assert_eq!(st.session.markers[0].name, "v1");
            assert_eq!(
                loaded(&st).len(),
                2,
                "its audio found from the session's folder"
            );
            assert_eq!(st.sessions.parked.len(), 1, "the session itself set aside");
            assert_eq!(std::fs::read(&path).unwrap(), before);
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn a_pack_backup_is_small_and_restores_after_its_audio_left_the_pack() {
        crate::feature_tests::with_data_files(&["prefs.json", "recent-sessions.json"], || {
            let dir = crate::feature_tests::folder("backups-pack-round-trip");
            let (mut st, _) = session(&dir);
            st.prefs.backups = true;
            st.prefs.backups_keep = 5;
            let show = dir.join("show");
            std::fs::create_dir_all(&show).unwrap();
            let path = show.join("Show.audpack");
            at(T0);
            st.save_session_to(path.clone());
            let first = loaded(&st);
            assert_eq!(first.len(), 2);
            assert!(
                !show.join("Backups").exists(),
                "nothing to back up the first time"
            );
            // Saved again: the session part as it was, a few KB, no audio.
            at(T0 + 60);
            st.session.markers = vec![af2_core::session::Marker {
                name: "second".into(),
                time: 1.0,
                length: 0.0,
                kind: Default::default(),
                ext_id: None,
            }];
            st.session_dirty = true;
            st.save_session_to(path.clone());
            let list = list_backups(&path);
            assert_eq!(list.len(), 1);
            assert!(list[0].pack);
            assert!(list[0].size < 64 * 1024, "{} bytes", list[0].size);
            assert!(list[0]
                .path
                .to_string_lossy()
                .ends_with(&format!("Show {}.audpack-session", stamp(T0 + 60))));
            let b = read_pack_backup(&list[0].path).unwrap();
            assert_eq!(b.members.len(), 2);
            assert_eq!(b.pack, "Show.audpack");
            let store = media_store(&show.join("Backups"), "Show");
            assert!(!store.exists(), "the pack still has all its audio");
            // The imported file leaves the session, and so the pack.
            let guest = st
                .session
                .media
                .iter()
                .find(|m| m.name.contains("guest"))
                .map(|m| m.id)
                .unwrap();
            for t in &mut st.session.tracks {
                t.clips.retain(|c| c.media != guest);
            }
            st.session.media.retain(|m| m.id != guest);
            st.session_dirty = true;
            at(T0 + 120);
            st.save_session_to(path.clone());
            assert_eq!(pack::read_index(&path).unwrap().members.len(), 1);
            // ...but the backups still need it: kept beside them.
            let kept: Vec<String> = names(&store);
            assert_eq!(kept.len(), 1, "{kept:?}");
            assert!(kept[0].ends_with(".wav"), "{kept:?}");
            assert_eq!(list_backups(&path).len(), 2);

            // The oldest backup restores whole, as a new one-file session.
            let pack_before = std::fs::read(&path).unwrap();
            let oldest = list_backups(&path).pop().unwrap();
            assert_eq!(oldest.stamp, stamp(T0 + 60));
            st.restore_backup(&oldest.path);
            wait(&mut st);
            assert!(st.session_path.is_none() && st.session_dirty);
            assert_eq!(st.storage(), Storage::OneFile);
            assert!(st.session.markers.is_empty(), "as the first save had it");
            let cache = st.sessions.cache.clone().expect("its own unpacked folder");
            assert!(inside(&cache, &cache_root()));
            assert_eq!(loaded(&st), first, "both files, the same length");
            for m in &st.session.media {
                assert!(inside(m.path.as_ref().unwrap(), &cache), "{:?}", m.path);
            }
            // Restoring never wrote over the session file, and saving the
            // restored session asks for a new place (here given).
            assert_eq!(std::fs::read(&path).unwrap(), pack_before);
            let restored = show.join("Show restored.audpack");
            at(T0 + 180);
            st.save_session_to(restored.clone());
            assert!(!st.session_dirty);
            assert_eq!(std::fs::read(&path).unwrap(), pack_before);
            assert_eq!(pack::read_index(&restored).unwrap().members.len(), 2);

            // Once no kept backup needs the stored audio, it goes.
            back_up_pack(&path, Some(1)).unwrap();
            prune_media_store(&path);
            assert_eq!(list_backups(&path).len(), 1);
            assert!(
                !store.exists(),
                "the media store went with the last backup needing it"
            );
            assert!(st.close_front());
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn restore_from_backup_needs_a_saved_session_and_lists_nothing_else() {
        let dir = crate::feature_tests::folder("backups-list-only-ours");
        let path = dir.join("Show.audpack");
        assert!(list_backups(&path).is_empty());
        let b = dir.join("Backups");
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(b.join(pack_backup_name("Show", T0)), "{}").unwrap();
        std::fs::write(b.join(backup_name("Show", T0 + 1)), "{}").unwrap();
        std::fs::write(b.join(pack_backup_name("Other", T0)), "{}").unwrap();
        std::fs::write(b.join("Show notes.txt"), "x").unwrap();
        let l = list_backups(&path);
        assert_eq!(l.len(), 2, "{l:?}");
        assert!(!l[0].pack && l[1].pack, "newest first");
        assert_eq!(stamp_shown(&l[0].stamp), "2027-01-15 08:00:01");
        assert_eq!(size_shown(812), "812 bytes");
        assert_eq!(size_shown(3 * 1024 * 1024), "3.0 MB");
        // A file that isn't a backup is refused, and nothing is opened.
        assert!(read_pack_backup(&l[1].path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
