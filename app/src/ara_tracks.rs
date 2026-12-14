// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! ARA plug-ins on tracks (VocAlign, Melodyne...): an ARA plug-in in an
//! audio track's effects, switched to ARA ("Use ARA" in its slot's menu),
//! plays that track's clips itself, edited, and can
//! see every other audio track's clips (a guide, say). This describes the
//! session to the plug-ins' documents (see `af2_vst3::ara`), and keeps
//! each document with the session when it is saved.

use std::collections::HashMap;
use std::path::PathBuf;

use af2_core::{EffectSlot, TrackKind};
use af2_vst3::ara::{Clip, Model};
use af2_vst3::{is_plugin, manager};

use crate::state::State;

/// An ARA slot: the slot, its bundle and its track.
struct Slot<'a> {
    slot: &'a EffectSlot,
    bundle: PathBuf,
    track: u64,
}

/// The ARA plug-ins on the session's audio tracks.
fn slots(st: &State) -> Vec<Slot<'_>> {
    let mut out = Vec::new();
    for t in st.session.tracks.iter().filter(|t| t.kind == TrackKind::Audio) {
        for s in t.chain.iter().filter(|s| is_plugin(&s.effect)) {
            let Some(found) = af2_vst3::cid_of(&s.effect).and_then(|c| manager().find(c)) else {
                continue;
            };
            if found.info.ara && s.plugin_data().use_ara {
                out.push(Slot {
                    slot: s,
                    bundle: found.bundle.clone(),
                    track: t.id,
                });
            }
        }
    }
    out
}

/// After an edit: describes the session to the ARA plug-ins' documents.
/// Builds the chains again when a plug-in copy has to start afresh (it
/// was put on another track, or became or stopped being ARA's).
pub fn sync(st: &mut State) {
    if slots(st).is_empty() && !af2_vst3::ara::active() {
        return;
    }
    name_for_files(st);
    let found = slots(st);
    // The selected clips, for capturing (VocAlign takes what is selected).
    let mut sel: Vec<u64> = if st.clip_sel.is_empty() {
        st.selected_clip.into_iter().collect()
    } else {
        st.clip_sel.clone()
    };
    let sel_ids: HashMap<u64, u64> = st
        .session
        .tracks
        .iter()
        .flat_map(|t| t.clips.iter())
        .map(|c| (c.id, ara_id(c.ext_id.as_deref(), c.id)))
        .collect();
    let mut sel: Vec<u64> = sel.drain(..).map(|id| sel_ids.get(&id).copied().unwrap_or(id)).collect();
    sel.sort_unstable();
    let bundles: Vec<PathBuf> = {
        let mut b: Vec<PathBuf> = found.iter().map(|s| s.bundle.clone()).collect();
        b.dedup();
        b
    };
    let changed_sel = SEL.with(|l| {
        let mut l = l.borrow_mut();
        let new = (sel.clone(), bundles.clone());
        let c = *l != new;
        *l = new;
        c
    });
    if changed_sel {
        std::thread::spawn(move || {
            for b in bundles {
                af2_vst3::ara::select(&b, sel.clone());
            }
        });
    }
    let keys: HashMap<String, u64> = found
        .iter()
        .map(|s| (af2_vst3::live::slot_key(s.slot), s.track))
        .collect();
    let mut models: HashMap<PathBuf, Model> = HashMap::new();
    if !found.is_empty() {
        // Each maker's document holds only the tracks its plug-ins are on,
        // as DAWs do (VocAlign wants itself on the guide's track too, and
        // Auto-Tune Pro fails storing clips that none of its copies play).
        for s in &found {
            if models.contains_key(&s.bundle) {
                continue;
            }
            let tracks: Vec<u64> =
                found.iter().filter(|o| o.bundle == s.bundle).map(|o| o.track).collect();
            let mut m = model(st, &tracks);
            m.archive = s.slot.plugin_data().ara_doc;
            models.insert(s.bundle.clone(), m);
        }
        // The first slot with a saved document gives it, if another came
        // first without one.
        for s in &found {
            if let (Some(m), Some(doc)) = (models.get_mut(&s.bundle), s.slot.plugin_data().ara_doc) {
                if m.archive.is_none() {
                    m.archive = Some(doc);
                }
            }
        }
    }
    // Only when something changed: the slots, the clips, the audio that
    // is in, the saved documents.
    let mut h = std::collections::hash_map::DefaultHasher::new();
    {
        use std::hash::{Hash, Hasher};
        let mut k: Vec<_> = keys.iter().collect();
        k.sort();
        k.hash(&mut h);
        let mut b: Vec<_> = models.iter().collect();
        b.sort_by(|x, y| x.0.cmp(y.0));
        for (path, m) in b {
            path.hash(&mut h);
            for (id, name, order) in &m.tracks {
                (id, name, order).hash(&mut h);
            }
            for (id, _, buf) in &m.sources {
                (id, std::sync::Arc::as_ptr(buf) as usize).hash(&mut h);
            }
            for c in &m.clips {
                (c.id, c.source, c.track, c.offset.to_bits(), c.duration.to_bits(), c.start.to_bits()).hash(&mut h);
            }
            m.archive.is_some().hash(&mut h);
        }
        h.write_u8(0);
    }
    let sig = std::hash::Hasher::finish(&h);
    if LAST.with(|l| l.replace(Some(sig))) == Some(sig) {
        return;
    }
    if af2_vst3::ara::set(keys, models) {
        st.live_all_tracks();
    }
}

/// The id an ARA plug-in knows a clip or audio file by, kept in its saved
/// document: from the object's id in the session file when it has one
/// (an `.audfrm` file numbers clips afresh each time it is opened), else
/// the session's own id. The top bit keeps the two kinds apart.
fn ara_id(ext: Option<&str>, id: u64) -> u64 {
    match ext {
        Some(e) => {
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            for b in e.bytes() {
                h ^= b as u64;
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
            (h >> 1) | (1 << 63)
        }
        None => id,
    }
}

/// Gives every clip and audio file on an ARA track its id in the session
/// file now, so the ids a saved document holds are the ones it is
/// opened with.
fn name_for_files(st: &mut State) {
    let on: Vec<u64> = slots(st).iter().map(|s| s.track).collect();
    if on.is_empty() {
        return;
    }
    let mut media = Vec::new();
    for t in st.session.tracks.iter_mut().filter(|t| t.kind == TrackKind::Audio) {
        for c in &mut t.clips {
            if c.ext_id.is_none() {
                c.ext_id = Some(af2_interop::audfrm::new_uuid());
            }
            media.push(c.media);
        }
    }
    for m in st.session.media.iter_mut().filter(|m| media.contains(&m.id)) {
        if m.ext_id.is_none() {
            m.ext_id = Some(af2_interop::audfrm::new_uuid());
        }
    }
}

thread_local! {
    static LAST: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    static SEL: std::cell::RefCell<(Vec<u64>, Vec<PathBuf>)> = const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
}

/// The audio tracks `on` and their clips, as a document holds them.
fn model(st: &State, on: &[u64]) -> Model {
    let mut m = Model::default();
    let mut used = Vec::new();
    for (order, t) in st
        .session
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Audio)
        .enumerate()
    {
        if !on.contains(&t.id) {
            continue;
        }
        m.tracks.push((t.id, t.name.clone(), order as i32));
        for c in t.clips.iter().filter(|c| !c.muted) {
            let item = st.session.media(c.media);
            let source = ara_id(item.and_then(|x| x.ext_id.as_deref()), c.media);
            if !used.contains(&c.media) {
                let Some(buf) = st.media_buffer(c.media) else {
                    continue;
                };
                let name = item.map(|x| x.name.clone()).unwrap_or_default();
                m.sources.push((source, name, buf));
                used.push(c.media);
            }
            m.clips.push(Clip {
                id: ara_id(c.ext_id.as_deref(), c.id),
                source,
                track: t.id,
                offset: c.offset,
                duration: c.length,
                start: c.start,
            });
        }
    }
    m
}

/// Before saving: each ARA plug-in's document into its slots.
pub fn capture(st: &mut State) {
    let found: Vec<(PathBuf, String)> = slots(st)
        .iter()
        .map(|s| (s.bundle.clone(), af2_vst3::live::slot_key(s.slot)))
        .collect();
    let mut docs: HashMap<PathBuf, Option<String>> = HashMap::new();
    for (bundle, _) in &found {
        if !docs.contains_key(bundle) {
            docs.insert(bundle.clone(), af2_vst3::ara::archive(bundle));
        }
    }
    for t in st.session.tracks.iter_mut() {
        for s in t.chain.iter_mut() {
            let key = af2_vst3::live::slot_key(s);
            let Some((bundle, _)) = found.iter().find(|(_, k)| *k == key) else {
                continue;
            };
            if let Some(Some(doc)) = docs.get(bundle) {
                let mut d = s.plugin_data();
                if d.ara_doc.as_deref() != Some(doc) {
                    d.ara_doc = Some(doc.clone());
                    s.set_plugin_data(&d);
                    st.session_dirty = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af2_core::AudioBuffer;
    use af2_vst3::protocol::ClassInfo;
    use af2_vst3::Found;

    const CID: &str = "A4A0A0A0A0A0A0A0A0A0A0A0A0A0A0A1";

    #[test]
    fn an_ara_plug_in_on_a_track_marks_its_slot_and_describes_every_audio_clip() {
        manager().registry_mutex().lock().unwrap().plugins.push(Found {
            bundle: PathBuf::from("C:/nowhere/Test ARA.vst3"),
            info: ClassInfo {
                cid: CID.into(),
                name: "Test ARA".into(),
                ara: true,
                ..Default::default()
            },
        });
        let mut st = State::new();
        let buf = AudioBuffer::new(8_000, 1, 16_000);
        let guide = st.add_doc("guide.wav".into(), None, buf.clone());
        let dub = st.add_doc("dub.wav".into(), None, buf);
        st.session.tracks.clear();
        let t1 = st.add_track_kind(TrackKind::Audio);
        let t2 = st.add_track_kind(TrackKind::Audio);
        let bus = st.add_track_kind(TrackKind::Bus);
        st.place_doc(guide, t1, 0.0);
        st.place_doc(dub, t2, 0.5);
        st.place_doc(guide, t2, 3.0);
        let k2 = st.session.tracks.iter().position(|t| t.id == t2).unwrap();
        st.session.tracks[k2].clips[1].muted = true;
        let ara_slot = || {
            let mut s = crate::plugins::new_slot(&format!("vst3:{CID}"));
            let mut d = s.plugin_data();
            d.use_ara = true;
            s.set_plugin_data(&d);
            s
        };
        // Not switched to ARA: a plain effect.
        st.session.tracks[k2].chain.push(crate::plugins::new_slot(&format!("vst3:{CID}")));
        assert!(slots(&st).is_empty(), "ARA is off until it is chosen");
        st.session.tracks[k2].chain.clear();
        st.session.tracks[k2].chain.push(ara_slot());
        let kb = st.session.tracks.iter().position(|t| t.id == bus).unwrap();
        st.session.tracks[kb].chain.push(ara_slot());

        let found = slots(&st);
        assert_eq!(found.len(), 1, "only the audio track's slot is ARA's");
        assert_eq!(found[0].track, t2);
        let key = af2_vst3::live::slot_key(found[0].slot);
        drop(found);
        let m = model(&st, &[t1, t2, bus]);
        let tracks: Vec<u64> = m.tracks.iter().map(|t| t.0).collect();
        assert_eq!(tracks, vec![t1, t2], "audio tracks only, no bus");
        assert_eq!(m.sources.len(), 2, "one source per media");
        assert_eq!(m.clips.len(), 2, "the muted clip stays out");
        let only = model(&st, &[t2]);
        assert_eq!(only.tracks.len(), 1, "only the tracks the plug-in is on");
        assert_eq!(only.clips.len(), 1);
        let dub_clip = m.clips.iter().find(|c| c.track == t2).unwrap();
        assert_eq!((dub_clip.start, dub_clip.offset), (0.5, 0.0));

        sync(&mut st);
        assert_eq!(af2_vst3::ara::track_of(&key), Some(t2));
        // The plug-in taken off: the slot is no longer ARA's.
        st.session.tracks[k2].chain.clear();
        sync(&mut st);
        assert_eq!(af2_vst3::ara::track_of(&key), None);
    }
}
