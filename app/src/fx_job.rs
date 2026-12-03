// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Built-in effects slow enough on a long file to run in the background
//! (the AI Voice Clean-up): the window keeps working, the status bar shows
//! how far it is, and the result lands as one undoable edit, kept to the
//! spectral selection if there was one, as any effect is.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;

use af2_core::{AudioBuffer, Range};
use af2_dsp::Effect;

use crate::i18n::tr;
use crate::state::{DocId, State};

/// An effect running in the background.
pub struct FxJob {
    doc: DocId,
    version: u64,
    effect: Effect,
    range: Range,
    spectral: bool,
    fft: usize,
    progress: Arc<AtomicU32>,
    rx: Receiver<AudioBuffer>,
}

/// The running effect and how far it is, 0..1.
pub fn progress(st: &State) -> Option<(Effect, f32)> {
    st.fx_job
        .as_ref()
        .map(|j| (j.effect, f32::from_bits(j.progress.load(Ordering::Relaxed))))
}

/// Starts `e` with `vals` on the current document's target (or its
/// spectral selection's stretch of time) in the background.
pub fn start(st: &mut State, e: Effect, vals: Vec<f32>) {
    if st.fx_job.is_some() {
        st.error(tr("An effect is already running."));
        return;
    }
    let fft = crate::spectral_select::edit_fft(st);
    let Some(doc) = st.doc() else { return };
    let spectral = doc.spectral_area().is_some();
    let range = if spectral { doc.fx_target(fft) } else { doc.target() };
    if range.is_empty() {
        return;
    }
    let seg = doc.buf.slice(range);
    let (id, version) = (doc.id, doc.version);
    let progress = Arc::new(AtomicU32::new(0));
    let p2 = progress.clone();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let out = e.process_with(&seg, &vals, &|f| p2.store(f.to_bits(), Ordering::Relaxed));
        let _ = tx.send(out);
    });
    st.fx_job = Some(FxJob {
        doc: id,
        version,
        effect: e,
        range,
        spectral,
        fft,
        progress,
        rx,
    });
}

/// Picks up a finished effect (called every frame).
pub fn poll(st: &mut State) {
    let Some(job) = &st.fx_job else { return };
    let out = match job.rx.try_recv() {
        Ok(b) => b,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => {
            let name = tr(job.effect.name());
            st.fx_job = None;
            st.error(tr!("{0} stopped unexpectedly.", name));
            return;
        }
    };
    let job = st.fx_job.take().unwrap();
    let Some(i) = st.docs.iter().position(|d| d.id == job.doc) else {
        return;
    };
    if st.docs[i].version != job.version {
        st.error(tr!(
            "The file changed while {0} ran, so it was not applied.",
            tr(job.effect.name())
        ));
        return;
    }
    let d = &mut st.docs[i];
    if job.spectral {
        if let Some(b) = d.fx_merge(job.range, &out, job.fft) {
            d.set_buffer_on(job.effect.name(), b);
        }
    } else {
        d.land_effect(job.effect.name(), job.range, out);
    }
}
