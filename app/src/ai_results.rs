// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! AI results that nobody has decided to keep yet. What AI Stems makes is
//! written to a folder of this run inside AudiForm 2's own files, opened
//! in the Files panel, and deleted when AudiForm 2 closes. Saving one
//! (Save As, Save Results, or saving a session that plays it) puts it
//! where the user wants it; closing with some unsaved asks first.
//!
//! A run that ended badly leaves its folder for a few days, so a session
//! recovered after a crash still finds its stems.

use std::path::{Path, PathBuf};

use crate::i18n::tr;
use crate::state::{data_dir, DocId, State};

/// How long the folder of a run that did not close normally is kept.
const KEEP_SECS: u64 = 3 * 24 * 3600;

fn root() -> PathBuf {
    data_dir().join("ai-results")
}

/// This run's folder.
pub fn dir() -> PathBuf {
    root().join(std::process::id().to_string())
}

/// `p` is a result nobody has saved (this run's or a crashed one's).
pub fn holds(p: &Path) -> bool {
    crate::sessions::inside(p, &root())
}

/// The open files that are unsaved results.
pub fn unsaved(st: &State) -> Vec<DocId> {
    st.docs
        .iter()
        .filter(|d| d.path.as_deref().is_some_and(holds))
        .map(|d| d.id)
        .collect()
}

/// Copies every unsaved result into `to` under its own name (numbered when
/// taken); each open file is then the saved one. Files with edits are left
/// to be saved as usual. Gives how many were saved.
pub fn save_into(st: &mut State, to: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(to).map_err(|e| format!("{}: {e}", to.display()))?;
    let mut n = 0;
    for id in unsaved(st) {
        let Some(from) = st.doc_by_id(id).filter(|d| !d.dirty).and_then(|d| d.path.clone()) else { continue };
        let dest = free_name(to, &from);
        // (Under another name until it is whole.)
        let part = dest.with_extension("part");
        std::fs::copy(&from, &part)
            .and_then(|_| std::fs::rename(&part, &dest))
            .map_err(|e| {
                let _ = std::fs::remove_file(&part);
                format!("{}: {e}", dest.display())
            })?;
        for m in &mut st.session.media {
            if m.path.as_deref() == Some(from.as_path()) {
                m.path = Some(dest.clone());
            }
        }
        for p in &mut st.sessions.parked {
            for m in &mut p.session.media {
                if m.path.as_deref() == Some(from.as_path()) {
                    m.path = Some(dest.clone());
                }
            }
        }
        if let Some(d) = st.docs.iter_mut().find(|d| d.id == id) {
            if let Some(f) = dest.file_name() {
                d.name = f.to_string_lossy().into_owned();
            }
            d.path = Some(dest);
        }
        n += 1;
    }
    Ok(n)
}

fn free_name(dir: &Path, from: &Path) -> PathBuf {
    let stem = from.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ext = from.extension().unwrap_or_default().to_string_lossy().into_owned();
    (1..)
        .map(|n| dir.join(if n == 1 { format!("{stem}.{ext}") } else { format!("{stem} ({n}).{ext}") }))
        .find(|p| !p.exists())
        .expect("a free name")
}

/// Save Results: asks for a folder. False when cancelled or it failed.
pub fn save_all(st: &mut State) -> bool {
    let Some(to) = crate::file_dialog::FileDialog::new()
        .set_title(tr("Folder for the Results"))
        .pick_folder()
    else {
        return false;
    };
    match save_into(st, &to) {
        Ok(n) => {
            st.toast_file(tr!("Saved {0} results.", n), to);
            true
        }
        Err(e) => {
            st.error(e);
            false
        }
    }
}

/// AudiForm 2 closes normally: this run's results go.
pub fn clear() {
    let d = dir();
    if d.is_dir() {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// At the start: folders of runs that ended days ago without clearing up.
pub fn tidy() {
    let now = std::time::SystemTime::now();
    for e in std::fs::read_dir(root()).into_iter().flatten().flatten() {
        let p = e.path();
        let Some(pid) = p.file_name().and_then(|n| n.to_str()).and_then(|n| n.parse::<u32>().ok()) else { continue };
        if crate::sessions::lock_held(pid) {
            continue;
        }
        let newest = std::fs::read_dir(&p)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| f.metadata().ok()?.modified().ok())
            .chain(e.metadata().ok().and_then(|m| m.modified().ok()))
            .max();
        if newest.and_then(|t| now.duration_since(t).ok()).is_some_and(|age| age.as_secs() > KEEP_SECS) {
            let _ = std::fs::remove_dir_all(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af2_core::AudioBuffer;

    #[test]
    fn a_result_is_kept_once_saved_and_gone_otherwise() {
        let mut st = State::new();
        st.engine = None;
        std::fs::create_dir_all(dir()).unwrap();
        let mut put = |name: &str| {
            let p = dir().join(name);
            std::fs::write(&p, name).unwrap();
            st.add_doc(name.into(), Some(p), AudioBuffer::new(44_100, 2, 10))
        };
        let (a, _b) = (put("song (Vocals).flac"), put("song (Rest).flac"));
        let elsewhere = st.add_doc("x.wav".into(), Some(std::env::temp_dir().join("x.wav")), AudioBuffer::new(44_100, 2, 10));
        assert_eq!(unsaved(&st).len(), 2);
        assert!(!unsaved(&st).contains(&elsewhere));
        let to = std::env::temp_dir().join(format!("af2-results-{}", std::process::id()));
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(to.join("song (Vocals).flac"), "an older one").unwrap();
        assert_eq!(save_into(&mut st, &to), Ok(2));
        // Never over a file that was there.
        assert_eq!(std::fs::read_to_string(to.join("song (Vocals).flac")).unwrap(), "an older one");
        let p = st.doc_by_id(a).unwrap().path.clone().unwrap();
        assert_eq!(p, to.join("song (Vocals) (2).flac"));
        assert!(unsaved(&st).is_empty());
        // One a session plays goes into the session's folder when it is
        // saved, and the session points there.
        let p2 = dir().join("song (Bass).wav");
        std::fs::create_dir_all(dir()).unwrap();
        std::fs::write(&p2, "x").unwrap();
        let b = st.add_doc("song (Bass).wav".into(), Some(p2), AudioBuffer::new(44_100, 2, 441));
        let t = st.add_track_kind(af2_core::TrackKind::Audio);
        st.place_doc(b, t, 0.0);
        assert_eq!(st.write_unsaved_media(&to.join("mix.af2s")), 1);
        let kept = st.doc_by_id(b).unwrap().path.clone().unwrap();
        assert!(!holds(&kept) && kept.is_file() && crate::sessions::inside(&kept, &to));
        assert!(st.session.media.iter().all(|m| m.path.as_deref() == Some(kept.as_path())));
        clear();
        assert!(!dir().exists() && p.is_file());
        let _ = std::fs::remove_dir_all(&to);
    }
}
