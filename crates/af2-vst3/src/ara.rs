// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! ARA plug-ins on tracks, the app's side.
//!
//! An ARA plug-in (VocAlign, Melodyne...) in a track's effects plays that
//! track's clips itself, reading their audio whenever it wants. Its host
//! process keeps one ARA document per bundle (see [`crate::host::ara`]);
//! this module keeps what each document should hold, as the app last
//! described the session ([`set`]), and brings every host process that
//! runs one of those plug-ins in step, sending only what changed (a
//! process that restarts is sent everything again, starting from the
//! archive the session was saved with).
//!
//! Every audio track and clip of the session goes into each document, so
//! a plug-in can pick another track's clip (a guide); only its own
//! track's clips are given to it to play.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use af2_core::AudioBuffer;

use crate::client::Conn;
use crate::live::manager;
use crate::protocol::{Message, Request};

/// One clip as the document holds it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clip {
    pub id: u64,
    /// The audio source (the clip's media).
    pub source: u64,
    pub track: u64,
    /// Seconds into the source where the clip starts.
    pub offset: f64,
    pub duration: f64,
    /// Where it plays on the timeline (seconds).
    pub start: f64,
}

/// What one bundle's ARA document should hold.
#[derive(Clone, Default)]
pub struct Model {
    /// Audio tracks: id, name and order.
    pub tracks: Vec<(u64, String, i32)>,
    /// Audio sources: id (the media's), name and audio.
    pub sources: Vec<(u64, String, Arc<AudioBuffer>)>,
    pub clips: Vec<Clip>,
    /// The document as the session saved it (base64), rebuilt first.
    pub archive: Option<String>,
}

/// What a host process was sent of one document.
#[derive(Default)]
struct Sent {
    tracks: HashMap<u64, (String, i32)>,
    sources: HashSet<u64>,
    clips: HashMap<u64, Clip>,
}

#[derive(Default)]
struct State {
    /// Slot key (a plug-in copy's) to its track, for ARA slots.
    slots: HashMap<String, u64>,
    models: HashMap<PathBuf, Model>,
    /// Per host process (by address, kept with a weak handle) and bundle.
    sent: Vec<(Weak<Conn>, PathBuf, Sent)>,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// Held while a host process is brought in step, so two never interleave.
fn syncing() -> &'static Mutex<()> {
    static S: OnceLock<Mutex<()>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// The track an ARA slot's copy plays (by the copy's key), if it is one.
pub fn track_of(key: &str) -> Option<u64> {
    state().lock().unwrap().slots.get(key).copied()
}

/// Describes the session: which slots (by key) are ARA plug-ins on which
/// tracks, and what each bundle's document should hold. Running copies
/// whose track changed are let go of (an ARA binding is for life): true
/// when any was, and the chains must be built again to start them anew.
/// Host processes are brought in step in the background.
pub fn set(slots: HashMap<String, u64>, models: HashMap<PathBuf, Model>) -> bool {
    let changed: Vec<String> = {
        let mut st = state().lock().unwrap();
        let changed = manager()
            .instances()
            .into_iter()
            .filter(|i| !i.offline && i.ara != slots.get(&i.key).copied())
            .map(|i| i.key.clone())
            .collect();
        st.slots = slots;
        st.models = models;
        changed
    };
    let any = !changed.is_empty();
    for key in changed {
        manager().forget(&key);
    }
    std::thread::spawn(sync_all);
    any
}

/// Whether anything is described at all (no ARA slots: nothing to do).
pub fn active() -> bool {
    !state().lock().unwrap().slots.is_empty()
}

/// Brings every host process running an ARA copy in step.
fn sync_all() {
    let mut targets: Vec<(Arc<Conn>, PathBuf)> = Vec::new();
    for i in manager().instances() {
        if i.ara.is_none() {
            continue;
        }
        if let Some(p) = i.plug() {
            let c = p.conn().clone();
            if !targets.iter().any(|(t, b)| Arc::ptr_eq(t, &c) && *b == *i.bundle()) {
                targets.push((c, i.bundle().clone()));
            }
        }
    }
    for (c, b) in targets {
        let _ = sync(&c, &b);
    }
}

/// Brings `conn`'s document for `bundle` in step with the model.
pub fn sync(conn: &Arc<Conn>, bundle: &Path) -> Result<(), String> {
    let _held = syncing().lock().unwrap();
    let path = bundle.to_string_lossy().into_owned();
    let model = {
        let mut st = state().lock().unwrap();
        st.sent.retain(|(w, _, _)| w.strong_count() > 0);
        st.models.get(bundle).cloned().unwrap_or_default()
    };
    // Take what was sent out of the list while talking to the process.
    let mut sent = {
        let mut st = state().lock().unwrap();
        match st
            .sent
            .iter()
            .position(|(w, b, _)| w.upgrade().is_some_and(|c| Arc::ptr_eq(&c, conn)) && b == bundle)
        {
            Some(k) => Some(st.sent.swap_remove(k).2),
            None => None,
        }
    };
    let fresh = sent.is_none();
    let s = sent.get_or_insert_with(Sent::default);
    let r = send_changes(conn, &path, &model, s, fresh);
    state()
        .lock()
        .unwrap()
        .sent
        .push((Arc::downgrade(conn), bundle.to_path_buf(), sent.unwrap_or_default()));
    r
}

fn send_changes(conn: &Arc<Conn>, path: &str, m: &Model, s: &mut Sent, fresh: bool) -> Result<(), String> {
    let restoring = fresh && m.archive.is_some();
    if let (true, Some(data)) = (restoring, &m.archive) {
        conn.ara(&Request::AraRestore {
            path: path.into(),
            data: data.clone(),
        })?;
    }
    // Clips that went, then sources nothing plays any more.
    let clips: HashMap<u64, Clip> = m.clips.iter().map(|c| (c.id, *c)).collect();
    let gone: Vec<u64> = s.clips.keys().filter(|k| !clips.contains_key(k)).copied().collect();
    for id in gone {
        conn.ara(&Request::AraRemoveClip { path: path.into(), id })?;
        s.clips.remove(&id);
    }
    let sources: HashSet<u64> = m.sources.iter().map(|(id, _, _)| *id).collect();
    let gone: Vec<u64> = s.sources.iter().filter(|k| !sources.contains(k)).copied().collect();
    for id in gone {
        conn.ara(&Request::AraRemoveSource { path: path.into(), id })?;
        s.sources.remove(&id);
    }
    for (id, name, order) in &m.tracks {
        if s.tracks.get(id) != Some(&(name.clone(), *order)) {
            conn.ara(&Request::AraTrack {
                path: path.into(),
                id: *id,
                name: name.clone(),
                order: *order,
            })?;
            s.tracks.insert(*id, (name.clone(), *order));
        }
    }
    for (id, name, buf) in &m.sources {
        if s.sources.contains(id) {
            continue;
        }
        conn.send_samples(path, *id, buf.rate as f64, &buf.channels)?;
        conn.ara(&Request::AraSource {
            path: path.into(),
            id: *id,
            name: name.clone(),
        })?;
        s.sources.insert(*id);
    }
    for c in &m.clips {
        if s.clips.get(&c.id) == Some(c) || !s.sources.contains(&c.source) {
            continue;
        }
        conn.ara(&Request::AraClip {
            path: path.into(),
            id: c.id,
            source: c.source,
            track: c.track,
            offset: c.offset,
            duration: c.duration,
            start: c.start,
        })?;
        s.clips.insert(c.id, *c);
    }
    if restoring {
        conn.ara(&Request::AraRestoreDone { path: path.into() })?;
    }
    Ok(())
}

/// Tells `bundle`'s ARA plug-ins which clips are selected in the app.
pub fn select(bundle: &Path, clips: Vec<u64>) {
    let path = bundle.to_string_lossy().into_owned();
    for i in manager().instances() {
        if i.ara.is_some() && !i.offline && i.bundle() == bundle && i.running() {
            if let Some(p) = i.plug() {
                let _ = p.conn().ara(&Request::AraSelect {
                    path: path.clone(),
                    clips: clips.clone(),
                });
                return;
            }
        }
    }
}

/// The document of `bundle`'s ARA plug-ins, as its plug-in stores it
/// (base64), from the process playing it. None when none plays.
pub fn archive(bundle: &Path) -> Option<String> {
    let i = manager()
        .instances()
        .into_iter()
        .find(|i| i.ara.is_some() && !i.offline && i.bundle() == bundle && i.running())?;
    let p = i.plug()?;
    match p.conn().ara(&Request::AraStore {
        path: bundle.to_string_lossy().into_owned(),
    }) {
        Ok(Message::State { data }) if !data.is_empty() => Some(data),
        _ => None,
    }
}
