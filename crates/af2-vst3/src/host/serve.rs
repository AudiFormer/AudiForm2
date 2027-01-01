// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The host process: plug-ins of one maker (or one plug-in) run here.
//!
//! Two threads. The stdin thread reads every frame and is the plug-ins'
//! audio thread: it runs `process` itself and handles resets and new
//! control values. Everything else goes to the main thread, which loads
//! plug-ins, keeps their settings and windows, and runs the window
//! messages. A load on the main thread never holds up the audio of the
//! other plug-ins in the process.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufWriter};
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::ara::{Bound, Document, Factory, Samples};
use super::clap::{ClapAudio, ClapPlugin};
use super::com::Edit;
use super::editor;
use super::module::Module;
use super::plugin::{Audio, Plugin};
use super::vst2::{Vst2Audio, Vst2Plugin};
use crate::protocol::*;

/// A running plug-in's main-thread half: VST3, VST 2 or CLAP.
enum AnyPlugin {
    V3(Plugin),
    V2(Vst2Plugin),
    Clap(ClapPlugin),
}

/// A running plug-in's audio half.
enum AnyAudio {
    V3(Audio),
    V2(Vst2Audio),
    Clap(ClapAudio),
}

impl AnyAudio {
    fn process(
        &mut self,
        input: &[f32],
        key: Option<&[f32]>,
        changes: &[(u32, f64)],
        events: &[Timed],
        out: &mut [f32],
    ) -> bool {
        match self {
            AnyAudio::V3(a) => a.process(input, key, changes, events, out),
            AnyAudio::V2(a) => a.process(input, changes, events, out),
            AnyAudio::Clap(a) => a.process(input, key, changes, events, out),
        }
    }

    fn reset(&mut self) {
        match self {
            AnyAudio::V3(a) => a.reset(),
            AnyAudio::V2(a) => a.reset(),
            AnyAudio::Clap(a) => a.reset(),
        }
    }

    fn queue(&mut self, changes: &[(u32, f64)]) {
        match self {
            AnyAudio::V3(a) => a.queue(changes),
            // The main thread sets a VST 2 plug-in's controls directly.
            AnyAudio::V2(_) => {}
            // Flushed into a CLAP plug-in at once (the audio role's job).
            AnyAudio::Clap(a) => a.queue(changes),
        }
    }
}

impl AnyPlugin {
    fn window(&self) -> &Option<editor::Window> {
        match self {
            AnyPlugin::V3(p) => &p.window,
            AnyPlugin::V2(p) => &p.window,
            AnyPlugin::Clap(p) => &p.window,
        }
    }

    fn window_mut(&mut self) -> &mut Option<editor::Window> {
        match self {
            AnyPlugin::V3(p) => &mut p.window,
            AnyPlugin::V2(p) => &mut p.window,
            AnyPlugin::Clap(p) => &mut p.window,
        }
    }

    fn set_params(&self, changes: &[(u32, f64)]) {
        match self {
            AnyPlugin::V3(p) => p.set_params(changes),
            AnyPlugin::V2(p) => p.set_params(changes),
            // The audio thread has flushed them in already.
            AnyPlugin::Clap(_) => {}
        }
    }

    /// Values the audio thread already gave the processor: a VST3
    /// controller (and its window) follows them; a VST 2 plug-in has them.
    fn follow(&self, changes: &[(u32, f64)]) {
        if let AnyPlugin::V3(p) = self {
            p.set_params(changes);
        }
    }

    fn take_edits(&self) -> Vec<Edit> {
        match self {
            AnyPlugin::V3(p) => p.take_edits(),
            AnyPlugin::V2(p) => p.take_edits(),
            AnyPlugin::Clap(p) => p.take_edits(),
        }
    }

    /// A control moved in the plug-in's window: a VST3 processor hears of
    /// it with the next block (a VST 2 plug-in has moved it itself).
    fn edited(&self, id: u32, v: f64) {
        if let AnyPlugin::V3(p) = self {
            if let Ok(mut q) = p.to_audio.lock() {
                q.push((id, v));
            }
        }
    }

    fn latency(&self) -> u32 {
        match self {
            AnyPlugin::V3(p) => p.latency(),
            AnyPlugin::V2(p) => p.latency(),
            AnyPlugin::Clap(p) => p.latency(),
        }
    }

    fn state(&self) -> Result<Vec<u8>, String> {
        match self {
            AnyPlugin::V3(p) => p.state(),
            AnyPlugin::V2(p) => p.state(),
            AnyPlugin::Clap(p) => p.state(),
        }
    }

    fn set_state(&self, b: &[u8]) -> Result<(), String> {
        match self {
            AnyPlugin::V3(p) => p.set_state(b),
            AnyPlugin::V2(p) => p.set_state(b),
            AnyPlugin::Clap(p) => p.set_state(b),
        }
    }

    fn idle(&self) {
        match self {
            AnyPlugin::V2(p) => p.idle(),
            AnyPlugin::Clap(p) => p.idle(),
            AnyPlugin::V3(_) => {}
        }
    }

    /// Its words for control values, when it has them (CLAP).
    fn texts(&self, values: &[(u32, f64)]) -> Option<Vec<String>> {
        match self {
            AnyPlugin::Clap(p) => Some(p.texts(values)),
            _ => None,
        }
    }

    /// Its window was hidden or shown again.
    fn shown(&self, on: bool) {
        if let AnyPlugin::Clap(p) = self {
            p.shown(on);
        }
    }
}

type Out = Arc<Mutex<BufWriter<io::Stdout>>>;

fn send(out: &Out, kind: u8, id: u32, payload: &[u8]) {
    let ok = out
        .lock()
        .map(|mut w| write_frame(&mut *w, kind, id, payload).is_ok())
        .unwrap_or(false);
    if !ok {
        // The app went away: nothing left to do.
        crate::exit_now(0);
    }
}

fn reply(out: &Out, id: u32, rid: u32, m: &Message) {
    send(out, CONTROL, id, &encode_control(rid, m));
}

enum ToMain {
    Control {
        id: u32,
        rid: u32,
        req: Request,
    },
    /// Control values that went to the processor with a block
    /// (automation, the app's moves while playing): the plug-in's own
    /// window follows them.
    Follow {
        id: u32,
        changes: Vec<(u32, f64)>,
    },
    /// A piece of an ARA source's audio.
    Samples(SamplesIn),
    Quit,
}

/// A plug-in copy bound to an ARA document, and the clips it was given.
struct Binding {
    id: u32,
    track: u64,
    bound: Bound,
    regions: HashSet<u64>,
}

/// One bundle's ARA document and who plays what in it.
struct AraDoc {
    doc: Document,
    /// Clip to its track.
    clips: HashMap<u64, u64>,
    bound: Vec<Binding>,
    /// The clips selected in the app.
    selected: Vec<u64>,
    /// Track names and places, for telling plug-ins which track they are on.
    tracks: HashMap<u64, (String, i32)>,
}

impl AraDoc {
    /// Gives each bound copy its track's clips, and takes back others.
    fn refresh(&mut self) {
        let AraDoc { doc, clips, bound, .. } = self;
        for b in bound.iter_mut() {
            let want: HashSet<u64> = clips
                .iter()
                .filter(|(c, t)| **t == b.track && doc.has_clip(**c))
                .map(|(c, _)| *c)
                .collect();
            for c in b.regions.difference(&want).copied().collect::<Vec<_>>() {
                b.bound.remove_region(doc, c);
                b.regions.remove(&c);
            }
            for c in want.difference(&b.regions).copied().collect::<Vec<_>>() {
                b.bound.add_region(doc, c);
                b.regions.insert(c);
            }
        }
        self.tell_selection();
    }

    /// Tells each bound copy what is selected: the app's selected clips,
    /// or with none selected its own track's clips (Auto-Tune Pro offers
    /// tracking only for selected clips). Selected clips it does not hold
    /// count as none.
    fn tell_selection(&self) {
        let picked: Vec<u64> = self.selected.iter().copied().filter(|c| self.doc.has_clip(*c)).collect();
        for b in &self.bound {
            let sel: Vec<u64> = if picked.is_empty() {
                b.regions.iter().copied().collect()
            } else {
                picked.clone()
            };
            b.bound.select(&self.doc, &sel);
        }
    }
}

/// The process's ARA documents, and source audio still coming in.
#[derive(Default)]
struct Ara {
    docs: HashMap<PathBuf, AraDoc>,
    incoming: HashMap<(PathBuf, u64), (f64, Vec<Vec<f32>>)>,
}

impl Ara {
    fn doc(&mut self, modules: &mut HashMap<PathBuf, Arc<Module>>, path: &PathBuf) -> Result<&mut AraDoc, String> {
        if !self.docs.contains_key(path) {
            let m = module(modules, path)?;
            let doc = Document::new(Factory::of(&m)?, "AudiForm 2")?;
            self.docs.insert(
                path.clone(),
                AraDoc {
                    doc,
                    clips: HashMap::new(),
                    bound: Vec::new(),
                    selected: Vec::new(),
                    tracks: HashMap::new(),
                },
            );
        }
        Ok(self.docs.get_mut(path).unwrap())
    }

    fn samples(&mut self, s: SamplesIn) {
        let key = (PathBuf::from(&s.path), s.source);
        let total = s.total as usize;
        let e = self
            .incoming
            .entry(key)
            .or_insert_with(|| (s.rate, vec![vec![0.0; total]; s.channels.len()]));
        e.0 = s.rate;
        for (dst, src) in e.1.iter_mut().zip(&s.channels) {
            if dst.len() != total {
                dst.resize(total, 0.0);
            }
            let at = (s.offset as usize).min(total);
            let n = src.len().min(total - at);
            dst[at..at + n].copy_from_slice(&src[..n]);
        }
    }

    /// Lets go of plug-in `id`'s binding, taking its clips off it first.
    fn unbind(&mut self, id: u32) {
        for d in self.docs.values_mut() {
            if let Some(k) = d.bound.iter().position(|b| b.id == id) {
                let b = d.bound.remove(k);
                for c in &b.regions {
                    b.bound.remove_region(&d.doc, *c);
                }
            }
        }
    }

    fn idle(&mut self) {
        for d in self.docs.values_mut() {
            d.doc.idle();
        }
    }
}

fn module(modules: &mut HashMap<PathBuf, Arc<Module>>, path: &PathBuf) -> Result<Arc<Module>, String> {
    match modules.get(path) {
        Some(m) => Ok(m.clone()),
        None => Module::open(path).map(|m| {
            let m = Arc::new(m);
            modules.insert(path.clone(), m.clone());
            m
        }),
    }
}

pub fn serve() -> i32 {
    crate::host_process_priority();
    let out: Out = Arc::new(Mutex::new(BufWriter::new(io::stdout())));
    let (to_main, from_reader) = mpsc::channel::<ToMain>();
    let (audio_tx, audio_rx) = mpsc::channel::<(u32, AnyAudio)>();
    let out2 = out.clone();
    let reader = std::thread::Builder::new()
        .name("plugin-audio".into())
        .spawn(move || audio_loop(out2, to_main, audio_rx));
    if reader.is_err() {
        return 1;
    }
    main_loop(out, from_reader, audio_tx);
    // Unloading plug-ins on the way out can hang or crash in them; the
    // process ends instead.
    crate::exit_now(0)
}

fn audio_loop(out: Out, to_main: mpsc::Sender<ToMain>, new_audio: mpsc::Receiver<(u32, AnyAudio)>) {
    crate::audio_priority();
    let mut stdin = io::stdin().lock();
    let mut audios: HashMap<u32, AnyAudio> = HashMap::new();
    let mut a = AudioIn::default();
    let mut processed: Vec<f32> = Vec::new();
    let mut bytes: Vec<u8> = Vec::new();
    // Copies taking a fast capture: live blocks pass them by meanwhile.
    let mut capturing: std::collections::HashSet<u32> = std::collections::HashSet::new();
    while let Ok(Some(frame)) = read_frame(&mut stdin) {
        while let Ok((id, au)) = new_audio.try_recv() {
            audios.insert(id, au);
        }
        let id = frame.id;
        match frame.kind {
            HELLO => send(&out, HELLO, 0, &VERSION.to_le_bytes()),
            AUDIO => {
                if decode_audio(&frame.payload, &mut a).is_none() {
                    continue;
                }
                processed.resize(a.frames * 2, 0.0);
                let ok = match audios.get_mut(&id) {
                    Some(_) if capturing.contains(&id) => {
                        processed.copy_from_slice(&a.samples);
                        false
                    }
                    Some(au) => {
                        // Every copy sees the session's own transport, as
                        // in any DAW: what a plug-in learned at a timeline
                        // position (a pitch tracker's graph) plays back at it.
                        if let (Some((t, playing)), AnyAudio::V3(v)) = (a.time, &mut *au) {
                            v.follows = true;
                            v.transport(t, playing);
                        }
                        if !a.changes.is_empty() {
                            let _ = to_main.send(ToMain::Follow {
                                id,
                                changes: a.changes.clone(),
                            });
                        }
                        au.process(
                            &a.samples,
                            a.key.as_deref(),
                            &a.changes,
                            &a.events,
                            &mut processed,
                        )
                    }
                    None => {
                        processed.copy_from_slice(&a.samples);
                        false
                    }
                };
                encode_audio_reply(&mut bytes, a.seq, ok, &processed);
                send(&out, AUDIO, id, &bytes);
            }
            SAMPLES => {
                if let Some(s) = decode_samples(&frame.payload) {
                    let _ = to_main.send(ToMain::Samples(s));
                }
            }
            CAPTURE => {
                if let (Some(c), Some(au)) = (decode_capture(&frame.payload), audios.get_mut(&id)) {
                    capturing.insert(id);
                    capture(au, &c, &mut processed);
                    if c.last {
                        capturing.remove(&id);
                    }
                }
            }
            CONTROL => {
                let Some((rid, req)) = decode_control::<Request>(&frame.payload) else {
                    continue;
                };
                match req {
                    Request::Reset => {
                        if let Some(au) = audios.get_mut(&id) {
                            au.reset();
                        }
                        reply(&out, id, rid, &Message::Ok);
                    }
                    Request::SetParams { changes } => {
                        if let Some(au) = audios.get_mut(&id) {
                            au.queue(&changes);
                        }
                        let _ = to_main.send(ToMain::Control {
                            id,
                            rid,
                            req: Request::SetParams { changes },
                        });
                    }
                    Request::Unload => {
                        audios.remove(&id);
                        let _ = to_main.send(ToMain::Control { id, rid, req });
                    }
                    req => {
                        let _ = to_main.send(ToMain::Control { id, rid, req });
                    }
                }
            }
            _ => {}
        }
    }
    let _ = to_main.send(ToMain::Quit);
}

/// Feeds a fast-capture piece through `au` block by block, as fast as it
/// goes, with the transport running at the piece's timeline positions;
/// after the last piece the transport stops where the take ended.
fn capture(au: &mut AnyAudio, c: &CaptureIn, out: &mut Vec<f32>) {
    const BLOCK: usize = 512;
    let frames = c.samples.len() / 2;
    let mut at = 0;
    while at < frames {
        let n = BLOCK.min(frames - at);
        if let AnyAudio::V3(v) = au {
            v.at((c.start + at as u64) as i64, true);
        }
        out.resize(n * 2, 0.0);
        au.process(&c.samples[at * 2..(at + n) * 2], None, &[], &[], out);
        at += n;
    }
    if c.last {
        let quiet = vec![0.0f32; BLOCK * 2];
        out.resize(BLOCK * 2, 0.0);
        if let AnyAudio::V3(v) = au {
            v.at((c.start + frames as u64) as i64, false);
        }
        au.process(&quiet, None, &[], &[], out);
    }
}

struct Loaded {
    plugin: AnyPlugin,
    params: Vec<ParamInfo>,
    /// Its presets (on the window's bar), the one last loaded or saved
    /// there, and where new ones go.
    presets: crate::presets::Kind,
    preset: Option<PathBuf>,
    folder: Option<PathBuf>,
    /// What loads it again, for its default settings.
    path: PathBuf,
    cid: String,
    rate: f64,
    /// Its settings fresh from loading, once known.
    defaults: Option<Vec<u8>>,
    /// Its window was closed at this time: it is only hidden, so opening
    /// it again is instant (building a plug-in's window can take a second
    /// or more), and is destroyed after [`KEEP_HIDDEN`].
    hidden: Option<Instant>,
}

/// How long a closed plug-in window stays ready to show again.
const KEEP_HIDDEN: Duration = Duration::from_secs(60);

fn main_loop(out: Out, rx: mpsc::Receiver<ToMain>, audio_tx: mpsc::Sender<(u32, AnyAudio)>) {
    let mut modules: HashMap<PathBuf, Arc<Module>> = HashMap::new();
    let mut plugins: HashMap<u32, Loaded> = HashMap::new();
    let mut ara = Ara::default();
    loop {
        let wait = if plugins
            .values()
            .any(|p| p.plugin.window().is_some() && p.hidden.is_none())
        {
            10
        } else if !plugins.is_empty() {
            15
        } else {
            50
        };
        let mut next = rx.recv_timeout(Duration::from_millis(wait));
        loop {
            match next {
                Ok(ToMain::Control { id, rid, req }) => {
                    handle(&out, &mut modules, &mut plugins, &mut ara, &audio_tx, id, rid, req)
                }
                Ok(ToMain::Samples(s)) => ara.samples(s),
                Ok(ToMain::Follow { id, changes }) => {
                    if let Some(l) = plugins.get(&id) {
                        l.plugin.follow(&changes);
                    }
                }
                Ok(ToMain::Quit) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout) => break,
            }
            next = match rx.try_recv() {
                Ok(m) => Ok(m),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return,
            };
        }
        for (&id, l) in plugins.iter_mut() {
            for e in l.plugin.take_edits() {
                let m = match e {
                    Edit::Param(pid, v) => {
                        l.plugin.edited(pid, v);
                        if let AnyPlugin::V3(p) = &l.plugin {
                            if let (Some(w), Some(t)) = (&p.window, p.readout(pid, v)) {
                                w.set_readout(&t);
                            }
                        }
                        Message::ParamEdited { id: pid, value: v }
                    }
                    Edit::Begin(pid) => Message::BeginEdit { id: pid },
                    Edit::End(pid) => Message::EndEdit { id: pid },
                    Edit::Latency => Message::LatencyChanged {
                        latency: l.plugin.latency(),
                    },
                    Edit::Dirty => Message::Dirty,
                    Edit::Resize(..) => continue,
                    Edit::EditorClosed => {
                        // Hidden (by the window itself), kept a while.
                        l.hidden = Some(Instant::now());
                        l.plugin.shown(false);
                        Message::EditorClosed
                    }
                    Edit::Bypass(b) => Message::BypassPicked { bypassed: b },
                    Edit::Key(add) => Message::KeyPicked { add },
                    Edit::Space(record) => Message::SpacePressed { record },
                    Edit::LoadPreset(path) => {
                        let loaded = l
                            .presets
                            .read(&path)
                            .and_then(|blob| l.plugin.set_state(&blob));
                        match loaded {
                            Ok(()) => {
                                l.picked(Some(path));
                                // The app takes the new settings (and
                                // keeps them in the session).
                                Message::Dirty
                            }
                            Err(e) => {
                                l.alert(&format!("The preset could not be loaded: {e}"));
                                continue;
                            }
                        }
                    }
                    Edit::SavePreset(path) => {
                        let saved = l
                            .plugin
                            .state()
                            .and_then(|blob| l.presets.save(&path, &blob));
                        match saved {
                            Ok(at) => l.picked(Some(at)),
                            Err(e) => l.alert(&format!("The preset could not be saved: {e}")),
                        }
                        continue;
                    }
                    Edit::Default => {
                        let reset = defaults(&mut modules, l).and_then(|b| l.plugin.set_state(&b));
                        match reset {
                            Ok(()) => {
                                l.picked(None);
                                Message::Dirty
                            }
                            Err(e) => {
                                l.alert(&format!("The default settings could not be loaded: {e}"));
                                continue;
                            }
                        }
                    }
                };
                reply(&out, id, 0, &m);
            }
        }
        for l in plugins.values_mut() {
            if l.hidden.is_some_and(|t| t.elapsed() > KEEP_HIDDEN) {
                l.hidden = None;
                *l.plugin.window_mut() = None;
            }
            if let Some(w) = l.plugin.window() {
                w.tick();
            }
            l.plugin.idle();
        }
        ara.idle();
        if !plugins.is_empty() {
            editor::pump_messages();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle(
    out: &Out,
    modules: &mut HashMap<PathBuf, Arc<Module>>,
    plugins: &mut HashMap<u32, Loaded>,
    ara: &mut Ara,
    audio_tx: &mpsc::Sender<(u32, AnyAudio)>,
    id: u32,
    rid: u32,
    req: Request,
) {
    let err = |m: &str| Message::Error {
        message: m.to_string(),
    };
    let answer = match req {
        Request::Load {
            path,
            cid,
            rate,
            state,
            params,
            ara: ara_track,
        } => {
            let path = PathBuf::from(path);
            if crate::clap::is_clap_path(&path) {
                let blob = state.as_deref().and_then(base64_decode);
                let answer =
                    match ClapPlugin::load(&path, &cid, rate, blob.as_deref(), &params, &|_| {}) {
                        Ok((plugin, audio, info)) => {
                            // The audio half first: the app may send audio
                            // as soon as it hears back.
                            let _ = audio_tx.send((id, AnyAudio::Clap(audio)));
                            let (vendor, name) = (plugin.vendor.clone(), plugin.name.clone());
                            let l = Loaded::new(
                                AnyPlugin::Clap(plugin),
                                &info,
                                Start { path: &path, cid: &cid, rate, fresh: blob.is_none() && params.is_empty() },
                                &vendor,
                                &name,
                            );
                            plugins.insert(id, l);
                            Message::Loaded(info)
                        }
                        Err(e) => err(&e),
                    };
                reply(out, id, rid, &answer);
                return;
            }
            if crate::vst2::is_vst2_path(&path) {
                let blob = state.as_deref().and_then(base64_decode);
                let answer = match Vst2Plugin::load(&path, rate, blob.as_deref(), &params, &|_| {})
                {
                    Ok((plugin, audio, info)) => {
                        let _ = audio_tx.send((id, AnyAudio::V2(audio)));
                        let (vendor, name) = plugin.who(&path);
                        let l = Loaded::new(
                            AnyPlugin::V2(plugin),
                            &info,
                            Start { path: &path, cid: &cid, rate, fresh: blob.is_none() && params.is_empty() },
                            &vendor,
                            &name,
                        );
                        plugins.insert(id, l);
                        Message::Loaded(info)
                    }
                    Err(e) => err(&e),
                };
                reply(out, id, rid, &answer);
                return;
            }
            let module = module(modules, &path);
            let cid_text = cid.clone();
            let cid = cid_from_hex(&cid).ok_or_else(|| "The plug-in id is damaged.".to_string());
            let blob = state.as_deref().and_then(base64_decode);
            // An ARA plug-in on a track: bound to its maker's document. One
            // whose document cannot start plays as a plain effect.
            let doc = match ara_track {
                Some(_) => ara.doc(modules, &path).ok(),
                None => None,
            };
            match (module, cid) {
                (Ok(m), Ok(cid)) => {
                    let mut bound = None;
                    let loaded = match &doc {
                        Some(d) => Plugin::load_bound(&m, &cid, rate, blob.as_deref(), &params, &|_| {}, &mut |c| {
                            bound = d.doc.bind(c)
                        }),
                        None => Plugin::load(&m, &cid, rate, blob.as_deref(), &params, &|_| {}),
                    };
                    match loaded {
                        Ok((plugin, mut audio, mut info)) => {
                            if let (Some(b), Some(track)) = (bound, ara_track) {
                                audio.follows = true;
                                info.ara = true;
                                if let Some(d) = ara.docs.get_mut(&path) {
                                    if let Some((name, order)) = d.tracks.get(&track) {
                                        plugin.set_channel(&format!("af2-track-{track}"), name, *order as i64);
                                    }
                                    d.bound.push(Binding {
                                        id,
                                        track,
                                        bound: b,
                                        regions: HashSet::new(),
                                    });
                                    d.refresh();
                                }
                            }
                            // The audio half first: the app may send audio as
                            // soon as it hears back.
                            let _ = audio_tx.send((id, AnyAudio::V3(audio)));
                            let (vendor, name) = (plugin.vendor.clone(), plugin.name.clone());
                            let fresh = blob.is_none() && params.is_empty();
                            let mut l = Loaded::new(
                                AnyPlugin::V3(plugin),
                                &info,
                                Start { path: &path, cid: &cid_text, rate, fresh },
                                &vendor,
                                &name,
                            );
                            if let AnyPlugin::V3(p) = &l.plugin {
                                l.presets = crate::presets::Kind::Vst3(p.cid_hex.clone());
                                l.folder = l.presets.user_folder(&vendor, &name);
                            }
                            plugins.insert(id, l);
                            Message::Loaded(info)
                        }
                        Err(e) => err(&e),
                    }
                }
                (Err(e), _) | (_, Err(e)) => err(&e),
            }
        }
        Request::Unload => {
            ara.unbind(id);
            plugins.remove(&id);
            Message::Ok
        }
        Request::AraTrack { path, id: t, name, order } => match ara.doc(modules, &PathBuf::from(path)) {
            Ok(d) => {
                d.doc.track(t, &name, order);
                d.tracks.insert(t, (name, order));
                Message::Ok
            }
            Err(e) => err(&e),
        },
        Request::AraSource { path, id: src, name } => {
            let path = PathBuf::from(path);
            let incoming = ara.incoming.remove(&(path.clone(), src));
            match (ara.doc(modules, &path), incoming) {
                (Ok(d), Some((rate, channels))) => {
                    d.doc.source(src, &name, Arc::new(Samples { rate, channels }));
                    d.refresh();
                    Message::Ok
                }
                (Err(e), _) => err(&e),
                (_, None) => err("The source's audio did not come."),
            }
        }
        Request::AraClip {
            path,
            id: c,
            source,
            track,
            offset,
            duration,
            start,
        } => match ara.doc(modules, &PathBuf::from(path)) {
            Ok(d) => {
                d.doc.clip(c, source, track, offset, duration, start);
                d.clips.insert(c, track);
                d.refresh();
                Message::Ok
            }
            Err(e) => err(&e),
        },
        Request::AraRemoveClip { path, id: c } => {
            if let Some(d) = ara.docs.get_mut(&PathBuf::from(path)) {
                d.clips.remove(&c);
                d.refresh();
                d.doc.remove_clip(c);
            }
            Message::Ok
        }
        Request::AraRemoveSource { path, id: src } => {
            if let Some(d) = ara.docs.get_mut(&PathBuf::from(path)) {
                d.doc.remove_source(src);
            }
            Message::Ok
        }
        Request::AraStore { path } => match ara.docs.get_mut(&PathBuf::from(path)) {
            Some(d) => match d.doc.store() {
                Some(b) => Message::State { data: base64_encode(&b) },
                None => err("It would not store its document."),
            },
            None => Message::State { data: String::new() },
        },
        Request::AraRestore { path, data } => match (ara.doc(modules, &PathBuf::from(path)), base64_decode(&data)) {
            (Ok(d), Some(bytes)) => {
                if d.doc.begin_restore(bytes) {
                    Message::Ok
                } else {
                    err("It could not read its saved document.")
                }
            }
            (Err(e), _) => err(&e),
            (_, None) => err("The saved document is damaged."),
        },
        Request::AraSelect { path, clips } => {
            if let Some(d) = ara.docs.get_mut(&PathBuf::from(path)) {
                d.selected = clips;
                d.tell_selection();
            }
            Message::Ok
        }
        Request::AraRestoreDone { path } => {
            if let Some(d) = ara.docs.get_mut(&PathBuf::from(path)) {
                d.doc.end_restore();
                d.refresh();
            }
            Message::Ok
        }
        Request::GetState => match plugins.get(&id) {
            Some(l) => match l.plugin.state() {
                Ok(b) => Message::State {
                    data: base64_encode(&b),
                },
                Err(e) => err(&e),
            },
            None => err("The plug-in is not running."),
        },
        Request::DefaultState => match plugins.get_mut(&id) {
            Some(l) => match defaults(modules, l) {
                Ok(b) => Message::State {
                    data: base64_encode(&b),
                },
                Err(e) => err(&e),
            },
            None => err("The plug-in is not running."),
        },
        Request::SetState { data } => match (plugins.get_mut(&id), base64_decode(&data)) {
            (Some(l), Some(b)) => match l.plugin.set_state(&b) {
                Ok(()) => {
                    // Settings from the app (a preset from the rack, an
                    // undo): the bar's preset name no longer holds.
                    l.picked(None);
                    Message::Ok
                }
                Err(e) => err(&e),
            },
            (None, _) => err("The plug-in is not running."),
            (_, None) => err("The settings are damaged."),
        },
        Request::SetParams { changes } => {
            if let Some(l) = plugins.get(&id) {
                l.plugin.set_params(&changes);
            }
            Message::Ok
        }
        Request::OpenEditor {
            title,
            owner,
            bypassed,
            keys,
        } => match plugins.get_mut(&id) {
            Some(l) => {
                let answer = open_editor(l, &title, owner, bypassed);
                if let Some(w) = l.plugin.window() {
                    w.set_keys(keys);
                }
                answer
            }
            None => err("The plug-in is not running."),
        },
        Request::CloseEditor => {
            if let Some(l) = plugins.get_mut(&id) {
                if let Some(w) = l.plugin.window() {
                    #[cfg(windows)]
                    w.hide();
                    #[cfg(not(windows))]
                    let _ = w;
                    l.hidden.get_or_insert_with(Instant::now);
                    l.plugin.shown(false);
                }
            }
            Message::Ok
        }
        Request::ShowKeys { keys } => {
            if let Some(w) = plugins.get(&id).and_then(|l| l.plugin.window().as_ref()) {
                w.set_keys(keys);
            }
            Message::Ok
        }
        Request::ShowBypassed { bypassed } => {
            if let Some(w) = plugins.get(&id).and_then(|l| l.plugin.window().as_ref()) {
                #[cfg(windows)]
                w.set_bypassed(bypassed);
                #[cfg(not(windows))]
                let _ = (w, bypassed);
            }
            Message::Ok
        }
        Request::ParamText { values } => match plugins.get(&id) {
            Some(l) => match l.plugin.texts(&values) {
                Some(texts) => Message::Texts { texts },
                None => err("This plug-in does not word its values."),
            },
            None => err("The plug-in is not running."),
        },
        Request::Reset => Message::Ok,
    };
    let _ = plugins.get(&id).map(|l| l.params.len());
    reply(out, id, rid, &answer);
}

#[cfg(windows)]
fn open_editor(l: &mut Loaded, title: &str, owner: u64, bypassed: bool) -> Message {
    if let Some(w) = l.plugin.window() {
        w.set_bypassed(bypassed);
        w.set_title(title);
        w.show();
        l.hidden = None;
        l.plugin.shown(true);
        return Message::Ok;
    }
    let opened = match &l.plugin {
        AnyPlugin::V3(p) => {
            let Some(c) = p.controller.clone() else {
                return Message::Error {
                    message: "This plug-in has no window of its own.".into(),
                };
            };
            editor::Window::open(&c, title, owner, bypassed, p.edits.clone())
        }
        AnyPlugin::V2(p) => p.open_editor(title, owner, bypassed),
        AnyPlugin::Clap(p) => p.open_editor(title, owner, bypassed),
    };
    match opened {
        Ok(w) => {
            // Presets on the window's bar: VST3's in the folders every
            // VST3 host shares, the others' in AudiForm's own.
            w.set_presets(l.presets.clone(), l.folder.clone(), l.preset.as_deref());
            *l.plugin.window_mut() = Some(w);
            Message::Ok
        }
        Err(e) => Message::Error { message: e },
    }
}

#[cfg(not(windows))]
fn open_editor(_l: &mut Loaded, _title: &str, _owner: u64, _bypassed: bool) -> Message {
    Message::Error {
        message: "Plug-in windows open on Windows for now. The plug-in's controls are in its effect window.".into(),
    }
}

/// How a plug-in was started.
struct Start<'a> {
    path: &'a std::path::Path,
    cid: &'a str,
    rate: f64,
    /// With no settings of its own: what it has now are its defaults.
    fresh: bool,
}

impl Loaded {
    fn new(plugin: AnyPlugin, info: &crate::protocol::Loaded, s: Start, vendor: &str, name: &str) -> Loaded {
        let presets = crate::presets::Kind::of(s.cid);
        let folder = presets.user_folder(vendor, name);
        let defaults = if s.fresh { plugin.state().ok() } else { None };
        Loaded {
            plugin,
            params: info.params.clone(),
            presets,
            preset: None,
            folder,
            path: s.path.to_path_buf(),
            cid: s.cid.to_string(),
            rate: s.rate,
            defaults,
            hidden: None,
        }
    }

    /// The preset now on (None: none, or the settings changed since).
    fn picked(&mut self, p: Option<PathBuf>) {
        #[cfg(windows)]
        if let Some(w) = self.plugin.window() {
            w.set_preset(p.as_deref());
        }
        self.preset = p;
    }

    /// Tells the user something went wrong, on its window.
    fn alert(&self, text: &str) {
        #[cfg(windows)]
        if let Some(w) = self.plugin.window() {
            w.alert(text);
        }
        #[cfg(not(windows))]
        let _ = text;
    }
}

/// The settings plug-in `l` starts with: kept from when it was first
/// loaded fresh, else read from a fresh copy of it (loaded and let go).
fn defaults(modules: &mut HashMap<PathBuf, Arc<Module>>, l: &mut Loaded) -> Result<Vec<u8>, String> {
    if let Some(d) = &l.defaults {
        return Ok(d.clone());
    }
    let quiet = |_: &str| {};
    let blob = match &l.plugin {
        AnyPlugin::Clap(_) => {
            let (p, a, _) = ClapPlugin::load(&l.path, &l.cid, l.rate, None, &[], &quiet)?;
            let b = p.state();
            drop(a);
            drop(p);
            b?
        }
        AnyPlugin::V2(_) => {
            let (p, a, _) = Vst2Plugin::load(&l.path, l.rate, None, &[], &quiet)?;
            let b = p.state();
            drop(a);
            drop(p);
            b?
        }
        AnyPlugin::V3(_) => {
            let m = module(modules, &l.path)?;
            let cid = cid_from_hex(&l.cid).ok_or("The plug-in id is damaged.")?;
            let (p, a, _) = Plugin::load(&m, &cid, l.rate, None, &[], &quiet)?;
            let b = p.state();
            drop(a);
            drop(p);
            b?
        }
    };
    l.defaults = Some(blob.clone());
    Ok(blob)
}
