// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright the AudiForm 2 contributors
//! Window > Add-ons: programs of their own that work with AudiForm.
//!
//! An add-on is a folder in `<data>/addons` with an `addon.json` saying
//! what it is called and which program to run. AudiForm starts it with
//! `--audiform <folder>`, and the two talk through small JSON files there
//! (each written beside its place, then renamed into it):
//!
//! - `selection.json`, AudiForm's: what is selected, and the theme's colours.
//! - `request-<any>.json`, the add-on's: `{"action":"audio"}` asks for the
//!   selected audio (as WAV files), `{"action":"open","items":[...]}` opens
//!   files, or puts them on a new track under the one they came from.
//! - `reply-<any>.json`, the answer to it.

use crate::i18n::tr;
use crate::state::{data_dir, Mode, State};
use af2_core::{AudioBuffer, TrackId};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Duration;

#[derive(Deserialize, Clone)]
struct Info {
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    description: String,
    /// From the add-on's folder, or a full path.
    program: PathBuf,
}

struct Addon {
    info: Info,
    dir: PathBuf,
}

/// A piece of audio on its way to an add-on or back.
#[derive(Serialize, Deserialize, Clone)]
struct Item {
    path: PathBuf,
    #[serde(default)]
    name: String,
    /// Where it plays (seconds), and on which track.
    #[serde(default)]
    at: Option<f64>,
    #[serde(default)]
    track: Option<TrackId>,
}

#[derive(Deserialize)]
struct Request {
    action: String,
    #[serde(default)]
    items: Vec<Item>,
}

/// Something read or written in the background, then finished here.
enum Work {
    Ask(PathBuf, Request),
    Opened(PathBuf, Vec<(Item, AudioBuffer)>),
    Gone(u64),
}

struct Running {
    key: u64,
    addon: PathBuf,
    folder: PathBuf,
    /// The selection as last told.
    told: String,
}

#[derive(Default)]
pub struct Addons {
    running: Vec<Running>,
    next: u64,
    link: Option<(std::sync::mpsc::Sender<Work>, Receiver<Work>)>,
}

fn root() -> PathBuf {
    data_dir().join("addons")
}

fn installed() -> Vec<Addon> {
    let mut all: Vec<Addon> = std::fs::read_dir(root())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let text = std::fs::read_to_string(e.path().join("addon.json")).ok()?;
            let info: Info = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
            Some(Addon { info, dir: e.path() })
        })
        .collect();
    all.sort_by_key(|a| a.info.name.to_lowercase());
    all
}

/// The Window menu's Add-ons, when there are any.
pub fn menu(ui: &mut egui::Ui, st: &mut State) {
    if !root().is_dir() {
        return;
    }
    let all = installed();
    if all.is_empty() {
        return;
    }
    ui.separator();
    ui.menu_button(tr("Add-ons"), |ui| {
        for a in &all {
            let tip = format!("{} {}\n{}", a.info.name, a.info.version, a.info.description);
            if ui.button(&a.info.name).on_hover_text(tip.trim()).clicked() {
                start(ui.ctx(), st, a);
                ui.close_menu();
            }
        }
        ui.separator();
        if ui.button(tr("Open Add-ons Folder")).clicked() {
            crate::sessions::reveal_dir(&root());
            ui.close_menu();
        }
    });
}

fn start(ctx: &egui::Context, st: &mut State, a: &Addon) {
    // (Its own window comes forward if it is asked for twice: one each.)
    if st.addons.running.iter().any(|r| r.addon == a.dir) {
        return st.error(crate::i18n::fill(tr("{0} is already open."), &[&a.info.name]));
    }
    let key = st.addons.next;
    st.addons.next += 1;
    let folder = std::env::temp_dir()
        .join("audiform2-addons")
        .join(format!("{}-{key}", std::process::id()));
    let program = a.dir.join(&a.info.program);
    let begun = std::fs::create_dir_all(&folder).and_then(|()| {
        let told = describe(st);
        put(&folder.join("selection.json"), &told)?;
        let child = std::process::Command::new(&program)
            .arg("--audiform")
            .arg(&folder)
            .current_dir(&a.dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        Ok((told, child))
    });
    let (told, mut child) = match begun {
        Ok(v) => v,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&folder);
            return st.error(crate::i18n::fill(tr("Couldn't start {0}: {1}"), &[&a.info.name, &e.to_string()]));
        }
    };
    let tx = st.addons.link.get_or_insert_with(channel).0.clone();
    let (ctx, dir) = (ctx.clone(), folder.clone());
    // Waits for what it asks, so AudiForm needn't draw to hear it.
    std::thread::spawn(move || {
        loop {
            for (at, r) in requests(&dir) {
                let _ = tx.send(Work::Ask(at, r));
                ctx.request_repaint();
            }
            if !matches!(child.try_wait(), Ok(None)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(120));
        }
        let _ = tx.send(Work::Gone(key));
        ctx.request_repaint();
    });
    st.addons.running.push(Running { key, addon: a.dir.clone(), folder, told });
}

/// The requests in `dir`, taken out of it.
fn requests(dir: &Path) -> Vec<(PathBuf, Request)> {
    let mut all = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_prefix("request-").and_then(|n| n.strip_suffix(".json")) else {
            continue;
        };
        let text = std::fs::read_to_string(e.path());
        // (Still being put there: the next look finds it.)
        let Ok(text) = text else { continue };
        if std::fs::remove_file(e.path()).is_err() {
            continue;
        }
        let reply = dir.join(format!("reply-{id}.json"));
        match serde_json::from_str(&text) {
            Ok(r) => all.push((reply, r)),
            Err(e) => answer(&reply, Err(e.to_string())),
        }
    }
    all
}

fn put(to: &Path, text: &str) -> std::io::Result<()> {
    let part = to.with_extension("tmp");
    std::fs::write(&part, text)?;
    std::fs::rename(&part, to)
}

fn answer(reply: &Path, r: Result<Value, String>) {
    let v = r.unwrap_or_else(|e| json!({ "ok": false, "error": e }));
    let _ = put(reply, &v.to_string());
}

/// The selected clips that hold audio.
fn clips(st: &State) -> Vec<(TrackId, af2_core::session::Clip)> {
    if st.mode != Mode::Multitrack {
        return Vec::new();
    }
    let ids = crate::clip_ops::selected(st);
    let tracks = st.session.tracks.iter();
    tracks
        .flat_map(|t| t.clips.iter().map(move |c| (t.id, c)))
        .filter(|(_, c)| ids.contains(&c.id) && st.media_docs.contains_key(&c.media))
        .map(|(t, c)| (t, c.clone()))
        .collect()
}

/// What is selected (the file's selection, or all of it), in words.
fn label(st: &State) -> (String, usize) {
    let clips = clips(st);
    match &clips[..] {
        [] if st.mode == Mode::Waveform => match st.doc() {
            Some(d) => (crate::separation::describe(st).map_or(d.name.clone(), |s| s.label), 1),
            None => (String::new(), 0),
        },
        [] => (String::new(), 0),
        [(_, c)] => (c.name.clone(), 1),
        more => (crate::i18n::fill(tr("{0} clips"), &[&more.len().to_string()]), more.len()),
    }
}

fn describe(st: &State) -> String {
    let (label, count) = label(st);
    let th = &st.theme;
    let hex = |c: crate::theme::Rgb| format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
    json!({
        "version": 1,
        "label": label,
        "count": count,
        "theme": {
            "bg": hex(th.background),
            "panel": hex(th.panel),
            "text": hex(th.text),
            "accent": hex(th.accent),
            "dim": hex(th.text_dim),
        },
    })
    .to_string()
}

/// The selected audio: each clip's own part of its file, or the file's
/// selection (all of it with none).
fn audio(st: &State) -> Vec<(Item, Arc<AudioBuffer>, af2_core::buffer::Range)> {
    let range = |b: &AudioBuffer, a: f64, z: f64| {
        let at = |t: f64| ((t * b.rate as f64).round().max(0.0) as usize).min(b.frames());
        af2_core::buffer::Range { start: at(a), end: at(z) }
    };
    let item = |name: &str, at, track| Item { path: PathBuf::new(), name: name.into(), at: Some(at), track };
    let mut all: Vec<_> = clips(st)
        .into_iter()
        .filter_map(|(t, c)| {
            let b = st.media_buffer(c.media)?;
            let r = range(&b, c.offset, c.offset + c.source_len());
            Some((item(&c.name, c.start, Some(t)), b, r))
        })
        .collect();
    if let (Mode::Waveform, Some(d)) = (st.mode, st.doc()) {
        let (a, z) = d.sel.map_or((0.0, d.buf.duration_secs()), |(a, b)| (a.min(b), a.max(b)));
        all.push((item(&d.name, a.max(0.0), None), d.buf.clone(), range(&d.buf, a, z)));
    }
    all.retain(|(_, _, r)| r.end > r.start);
    all
}

/// Called every frame: tells add-ons what is selected, and answers them.
pub fn poll(st: &mut State) {
    if st.addons.running.is_empty() {
        return;
    }
    let now = describe(st);
    for r in &mut st.addons.running {
        if r.told != now && put(&r.folder.join("selection.json"), &now).is_ok() {
            r.told.clone_from(&now);
        }
    }
    let work: Vec<Work> = st.addons.link.iter().flat_map(|(_, rx)| rx.try_iter()).collect();
    for w in work {
        match w {
            Work::Ask(reply, r) => ask(st, reply, r),
            Work::Opened(reply, items) => {
                open(st, items);
                answer(&reply, Ok(json!({ "ok": true })));
            }
            Work::Gone(key) => {
                if let Some(i) = st.addons.running.iter().position(|r| r.key == key) {
                    let _ = std::fs::remove_dir_all(&st.addons.running.remove(i).folder);
                }
            }
        }
    }
}

fn ask(st: &mut State, reply: PathBuf, r: Request) {
    match r.action.as_str() {
        "audio" => {
            let (parts, (label, _)) = (audio(st), label(st));
            if parts.is_empty() {
                return answer(&reply, Err(tr("Nothing is selected in AudiForm.").into()));
            }
            std::thread::spawn(move || answer(&reply, write(&reply, parts, &label)));
        }
        "open" => {
            let tx = st.addons.link.get_or_insert_with(channel).0.clone();
            std::thread::spawn(move || {
                let read = |i: Item| match af2_io::decode_file(&i.path) {
                    Ok(b) => Ok((i, b)),
                    Err(e) => Err(format!("{}: {e}", i.path.display())),
                };
                match r.items.into_iter().map(read).collect::<Result<Vec<_>, _>>() {
                    Ok(v) if !v.is_empty() => {
                        let _ = tx.send(Work::Opened(reply, v));
                    }
                    Ok(_) => answer(&reply, Err("no items".into())),
                    Err(e) => answer(&reply, Err(e)),
                }
            });
        }
        other => answer(&reply, Err(format!("unknown action: {other}"))),
    }
}

type Part = (Item, Arc<AudioBuffer>, af2_core::buffer::Range);

fn write(reply: &Path, parts: Vec<Part>, label: &str) -> Result<Value, String> {
    let stem = reply.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let mut items = Vec::new();
    for (k, (mut item, buf, r)) in parts.into_iter().enumerate() {
        item.path = reply.with_file_name(format!("{stem}-{k}.wav"));
        af2_io::write_wav(&item.path, &buf.slice(r), af2_io::WavFormat::Float32)?;
        items.push(item);
    }
    Ok(json!({ "ok": true, "label": label, "items": items }))
}

/// Opens files: those with a place go on new tracks under their own.
fn open(st: &mut State, items: Vec<(Item, AudioBuffer)>) {
    let before = st.session.clone();
    let mut placed = None;
    // (Clips of one track come back on one.)
    let mut made: Vec<(TrackId, TrackId)> = Vec::new();
    for (item, buf) in items {
        let name = if item.name.is_empty() {
            item.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
        } else {
            item.name.clone()
        };
        let doc = st.add_doc(name.clone(), Some(item.path.clone()), buf);
        let under = item.track.and_then(|t| st.session.track_index(t).map(|i| (t, i)));
        let (Some((from, i)), Some(at)) = (under, item.at) else {
            st.current = Some(doc);
            st.mode = Mode::Waveform;
            continue;
        };
        let Some(m) = st.media_for_doc(doc) else { continue };
        let track = made.iter().find(|(t, _)| *t == from).map(|(_, to)| *to);
        let track = track.unwrap_or_else(|| {
            let id = st.session.add_track_of(af2_core::TrackKind::Audio);
            let color = st.theme.track_colors[st.session.tracks.len() % st.theme.track_colors.len().max(1)];
            if let Some(t) = st.session.track_mut(id) {
                (t.name, t.color) = (name.clone(), color);
            }
            st.session.move_track(id, i + 1);
            made.push((from, id));
            id
        });
        if let Some(c) = st.session.add_clip(track, m, at.max(0.0)) {
            placed = Some((track, c));
        }
    }
    if let Some((t, c)) = placed {
        (st.selected_track, st.selected_clip) = (Some(t), Some(c));
        st.clip_sel.clear();
        st.mode = Mode::Multitrack;
        st.commit_session("Add clip", before);
    }
}

impl Drop for Addons {
    fn drop(&mut self) {
        for r in &self.running {
            let _ = std::fs::remove_dir_all(&r.folder);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As an add-on does it: put a request there, wait for the answer.
    fn talk(st: &mut State, dir: &Path, r: Value) -> Value {
        put(&dir.join("request-1.json"), &r.to_string()).unwrap();
        for _ in 0..500 {
            for (to, r) in requests(dir) {
                ask(st, to, r);
            }
            poll(st);
            let reply = dir.join("reply-1.json");
            if let Ok(t) = std::fs::read_to_string(&reply) {
                std::fs::remove_file(reply).unwrap();
                return serde_json::from_str(&t).unwrap();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no answer");
    }

    #[test]
    fn an_add_on_takes_the_selection_and_gives_audio_back() {
        let mut st = State::new();
        st.engine = None;
        let dir = data_dir().join("addon-test");
        std::fs::create_dir_all(&dir).unwrap();
        st.addons.running.push(Running { key: 0, addon: "x".into(), folder: dir.clone(), told: String::new() });
        assert_eq!(talk(&mut st, &dir, json!({"action": "audio"}))["ok"], false);

        // A file: its selection.
        let mut b = AudioBuffer::new(48_000, 1, 48_000);
        b.channels[0].iter_mut().enumerate().for_each(|(i, v)| *v = i as f32 / 48_000.0);
        let id = st.add_doc("take.wav".into(), None, b);
        (st.current, st.mode) = (Some(id), Mode::Waveform);
        st.doc_mut().unwrap().sel = Some((0.5, 0.25));
        let r = talk(&mut st, &dir, json!({"action": "audio"}));
        let it = &r["items"][0];
        assert!(r["ok"] == true && it["at"] == 0.25 && it["track"].is_null(), "{r}");
        let path = PathBuf::from(it["path"].as_str().unwrap());
        let got = af2_io::decode_file(&path).unwrap();
        assert_eq!(got.frames(), 12_000);
        assert!((got.channels[0][0] - 0.25).abs() < 1e-6, "floats, as they are");
        let told = std::fs::read_to_string(dir.join("selection.json")).unwrap();
        let told: Value = serde_json::from_str(&told).unwrap();
        assert!(told["count"] == 1 && told["theme"]["bg"].as_str().unwrap().len() == 7, "{told}");

        // A trimmed clip: its part, and back under its track in one step.
        st.mode = Mode::Multitrack;
        st.session.tracks.clear();
        let t = st.add_track_kind(af2_core::TrackKind::Audio);
        let last = st.add_track_kind(af2_core::TrackKind::Audio);
        st.place_doc(id, t, 2.0);
        let c = st.selected_clip.unwrap();
        let (ti, ci) = st.session.find_clip(c).unwrap();
        let clip = &mut st.session.tracks[ti].clips[ci];
        (clip.offset, clip.length) = (0.5, 0.25);
        let r = talk(&mut st, &dir, json!({"action": "audio"}));
        let mut it = r["items"][0].clone();
        assert!(it["at"] == 2.0 && it["track"] == t, "{r}");
        it["name"] = json!("sung again");
        assert_eq!(talk(&mut st, &dir, json!({"action": "open", "items": [it]}))["ok"], true);
        let s = &st.session;
        assert_eq!(s.tracks.len(), 3);
        assert!(s.tracks[1].name == "sung again" && s.tracks[2].id == last);
        let c = &s.tracks[1].clips[0];
        assert!(c.start == 2.0 && (c.length - 0.25).abs() < 1e-6);
        st.undo();
        assert_eq!(st.session.tracks.len(), 2, "one step takes it back");

        // With no place: opened as a file.
        let n = st.docs.len();
        let r = talk(&mut st, &dir, json!({"action": "open", "items": [{"path": path, "name": "new"}]}));
        assert!(r["ok"] == true && st.docs.len() == n + 1 && st.mode == Mode::Waveform);
        assert_eq!(talk(&mut st, &dir, json!({"action": "open", "items": [{"path": "none.wav"}]}))["ok"], false);
        assert_eq!(talk(&mut st, &dir, json!({"action": "dance"}))["ok"], false);
    }

    /// The menu lists what `addon.json` files describe, and no more.
    #[test]
    fn add_ons_are_found_by_their_description() {
        let d = root().join("one");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::create_dir_all(root().join("empty")).unwrap();
        std::fs::write(d.join("addon.json"), r#"{"id":"one","name":"One","version":"1","program":"one.exe","description":"x"}"#).unwrap();
        let all = installed();
        assert!(all.len() == 1 && all[0].info.name == "One");
        std::fs::remove_dir_all(root()).unwrap();
    }
}
