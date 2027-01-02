// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Tests of features that cross several modules, driven through `State`
//! (and, where the behaviour lives in a panel, through a headless egui
//! frame). Files go under the temp folder; nothing here saves the
//! preferences.

#![allow(clippy::field_reassign_with_default)]

use std::path::{Path, PathBuf};

use af2_core::AudioBuffer;
use af2_dsp::Effect;

use crate::state::{DocId, Mode, State, View};

// ------------------------------------------------------------ helpers

/// A buffer whose every frame differs (a slow ramp per channel, the
/// channels apart), so edits show in the samples.
fn ramp(rate: u32, channels: usize, frames: usize) -> AudioBuffer {
    let mut b = AudioBuffer::new(rate, channels, frames);
    for (c, ch) in b.channels.iter_mut().enumerate() {
        for (i, s) in ch.iter_mut().enumerate() {
            *s = ((i % 997) as f32 / 997.0 - 0.5) * 0.5 / (c + 1) as f32;
        }
    }
    b
}

/// A state with one file open in the Waveform editor.
fn wave_state(buf: AudioBuffer) -> (State, DocId) {
    let mut st = State::new();
    let id = st.add_doc("t.wav".into(), None, buf);
    st.current = Some(id);
    st.mode = Mode::Waveform;
    (st, id)
}

fn doc(st: &State) -> &crate::state::Doc {
    st.doc().expect("a file is open")
}

/// A folder of its own for one test's files.
pub fn folder(test: &str) -> PathBuf {
    let d = std::env::temp_dir().join("af2-feature-tests").join(test);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_file(path: &Path, buf: &AudioBuffer, opts: &af2_io::export::Options) {
    af2_io::export::export_buffer(path, buf, opts, &Default::default()).unwrap();
}

fn opts(
    container: af2_io::export::Container,
    format: af2_io::export::SampleFormat,
) -> af2_io::export::Options {
    af2_io::export::Options {
        container,
        format,
        dither: false,
        ..Default::default()
    }
}

/// Opens `path` as the app does (decoded in the background) and waits.
fn open_and_wait(st: &mut State, path: &Path) -> DocId {
    st.load_file(path.to_path_buf(), None);
    for _ in 0..2000 {
        st.poll_jobs();
        if st.jobs.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let id = st.doc_for_path(path).expect("the file opened");
    st.current = Some(id);
    st.mode = Mode::Waveform;
    id
}

/// Memory of a real session: `AF2_RAM_SESSION=<.audpack>`. Opens it as
/// the app does, waits for every file, and prints the bytes its audio
/// takes, packed against plain floats; then renders 20 s of the mix and
/// counts the files unpacked to do so (AF2_UNPACK_TRACE=1 shows where).
#[test]
#[ignore]
fn ram_probe_real_session() {
    use std::sync::atomic::Ordering;
    let Some(path) = std::env::var_os("AF2_RAM_SESSION") else {
        return;
    };
    let mut st = State::new();
    let t0 = std::time::Instant::now();
    st.open_pack(std::path::Path::new(&path));
    for _ in 0..400_000 {
        st.poll_jobs();
        if st.jobs.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    eprintln!("opened in {:.1} s", t0.elapsed().as_secs_f64());
    let after_open = af2_core::chan::UNPACKS.load(Ordering::Relaxed);
    let mut seen = std::collections::HashSet::new();
    let (mut packed, mut plain, mut n) = (0usize, 0usize, 0usize);
    let ids: Vec<_> = st.media_docs.iter().map(|(m, d)| (*m, *d)).collect();
    for (m, d) in ids {
        if !seen.insert(d) {
            continue;
        }
        if let Some(b) = st.media_buffer(m) {
            packed += b.bytes();
            plain += b.frames() * b.num_channels() * 4;
            n += 1;
        }
    }
    let gb = |b: usize| b as f64 / (1u64 << 30) as f64;
    eprintln!(
        "{n} files: {:.2} GB packed, {:.2} GB as plain floats; unpacked while opening: {after_open}",
        gb(packed),
        gb(plain)
    );
    let t1 = std::time::Instant::now();
    let out = st.render_mix(60.0, 80.0, false);
    let mut h: u64 = 1469598103934665603;
    for c in &out.channels {
        let mut v = vec![0.0f32; c.frames()];
        c.read(0, &mut v);
        for x in v {
            h = (h ^ x.to_bits() as u64).wrapping_mul(1099511628211);
        }
    }
    eprintln!("render fingerprint {h:016x}");
    eprintln!(
        "20 s of the mix rendered in {:.2} s (peak {:.3}); unpacked to render: {}",
        t1.elapsed().as_secs_f64(),
        out.peak(),
        af2_core::chan::UNPACKS.load(Ordering::Relaxed) - after_open
    );
}

/// Runs the export job (a save) to its end.
fn finish_export(st: &mut State) {
    let ctx = egui::Context::default();
    for _ in 0..4000 {
        crate::export::poll(st, &ctx);
        if st.export.job.is_none() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("the save never finished");
}

fn marker(name: &str, time: f64, length: f64) -> af2_core::session::Marker {
    af2_core::session::Marker {
        name: name.into(),
        time,
        length,
        kind: Default::default(),
        ext_id: None,
    }
}

/// A headless window: frames run on one context, and what was drawn can
/// be searched for its text (to click a button by its label).
pub struct Ui {
    pub ctx: egui::Context,
    pub size: egui::Vec2,
    last: Vec<(String, egui::Rect)>,
}

impl Ui {
    pub fn new(w: f32, h: f32) -> Ui {
        Ui {
            ctx: egui::Context::default(),
            size: egui::vec2(w, h),
            last: Vec::new(),
        }
    }

    /// One frame of `f`, with `events`.
    pub fn frame(&mut self, events: Vec<egui::Event>, mut f: impl FnMut(&egui::Context)) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
            events,
            ..Default::default()
        };
        let out = self.ctx.run(input, |ctx| f(ctx));
        let mut texts = Vec::new();
        fn walk(s: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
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
        self.last = texts;
    }

    /// One frame of a central panel drawing `f`.
    pub fn panel(&mut self, events: Vec<egui::Event>, mut f: impl FnMut(&mut egui::Ui)) {
        self.frame(events, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |ui| f(ui));
        });
    }

    /// The texts drawn last frame, in drawing order.
    pub fn texts(&self) -> Vec<String> {
        self.last.iter().map(|t| t.0.clone()).collect()
    }

    /// Where text `t` was drawn last frame.
    pub fn find(&self, t: &str) -> Option<egui::Pos2> {
        self.last.iter().find(|x| x.0 == t).map(|x| x.1.center())
    }

    pub fn press(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        }
    }
}

// ------------------------------------------------------------ waveform editing

mod wave {
    use super::*;

    #[test]
    fn paste_goes_to_the_playhead_once_it_is_moved_off_the_selection() {
        let orig = ramp(8_000, 1, 8_000);
        let (mut st, _) = wave_state(orig.clone());
        // Select and copy 0.25..0.5 s (the cursor goes to its start).
        {
            let d = st.doc_mut().unwrap();
            d.sel = Some((0.25, 0.5));
            d.cursor = 0.25;
        }
        st.edit_copy();
        // The ruler moves the playhead to 0.75 s and keeps the selection.
        st.doc_mut().unwrap().cursor = 0.75;
        st.edit_paste();
        let b = &doc(&st).buf;
        assert_eq!(b.frames(), 10_000, "inserted, not pasted over the selection");
        assert_eq!(b.channels[0][..6_000], orig.channels[0][..6_000]);
        assert_eq!(b.channels[0][6_000..8_000], orig.channels[0][2_000..4_000]);
        assert_eq!(doc(&st).sel, Some((0.75, 1.0)));
        // With the playhead in the selection, paste still replaces it.
        let (mut st, _) = wave_state(orig.clone());
        {
            let d = st.doc_mut().unwrap();
            d.sel = Some((0.25, 0.5));
            d.cursor = 0.25;
        }
        st.edit_copy();
        st.edit_paste();
        assert_eq!(doc(&st).buf.frames(), 8_000);
    }

    #[test]
    fn undo_and_redo_walk_through_cut_paste_delete_and_an_effect() {
        let orig = ramp(8_000, 2, 8_000);
        let (mut st, _) = wave_state(orig.clone());
        // Cut 0.25..0.5 s.
        st.doc_mut().unwrap().sel = Some((0.25, 0.5));
        st.edit_cut();
        assert_eq!(doc(&st).buf.frames(), 6_000);
        let s1 = (*doc(&st).buf).clone();
        // Paste it back at the start.
        st.doc_mut().unwrap().sel = None;
        st.doc_mut().unwrap().cursor = 0.0;
        st.edit_paste();
        assert_eq!(doc(&st).buf.frames(), 8_000);
        assert_eq!(
            doc(&st).buf.channels[0][..2_000],
            orig.channels[0][2_000..4_000]
        );
        assert_eq!(
            doc(&st).sel,
            Some((0.0, 0.25)),
            "the pasted audio is selected"
        );
        let s2 = (*doc(&st).buf).clone();
        // Delete the last half second.
        st.doc_mut().unwrap().sel = Some((0.5, 1.0));
        st.edit_delete("Delete");
        assert_eq!(doc(&st).buf.frames(), 4_000);
        assert!(doc(&st).sel.is_none());
        let s3 = (*doc(&st).buf).clone();
        // Reverse the whole file.
        st.apply_effect(Effect::Reverse);
        let s4 = (*doc(&st).buf).clone();
        assert_eq!(s4.channels[1][0], s3.channels[1][3_999]);
        assert_eq!(doc(&st).history.undo_label(), Some("Reverse"));

        for want in [&s3, &s2, &s1, &orig] {
            st.undo();
            assert_eq!(&*doc(&st).buf, want);
        }
        st.undo();
        assert_eq!(&*doc(&st).buf, &orig, "nothing more to undo");
        for want in [&s1, &s2, &s3, &s4] {
            st.redo();
            assert_eq!(&*doc(&st).buf, want);
        }
        assert!(doc(&st).dirty);
    }

    #[test]
    fn a_new_edit_after_undo_drops_the_redo() {
        let (mut st, _) = wave_state(ramp(8_000, 1, 8_000));
        st.apply_effect(Effect::Invert);
        st.undo();
        st.apply_effect(Effect::Reverse);
        let now = (*doc(&st).buf).clone();
        st.redo();
        assert_eq!(*doc(&st).buf, now);
    }

    #[test]
    fn paste_to_new_file_opens_the_copied_audio_on_its_own() {
        let orig = ramp(8_000, 2, 8_000);
        let (mut st, first) = wave_state(orig.clone());
        assert!(!st.paste_to_new(), "nothing copied yet");
        st.doc_mut().unwrap().sel = Some((0.25, 0.5));
        st.edit_copy();
        assert!(st.paste_to_new());
        assert_eq!(st.docs.len(), 2);
        assert_ne!(st.current, Some(first));
        let d = doc(&st);
        assert_eq!(d.buf.frames(), 2_000);
        assert_eq!(d.buf.num_channels(), 2);
        assert!(d.dirty, "closing it asks to save");
        assert_eq!(d.buf.channels[0][0], orig.channels[0][2_000]);
        // The first file is untouched.
        let f = st.docs.iter().find(|d| d.id == first).unwrap();
        assert_eq!(*f.buf, orig);
    }

    #[test]
    fn five_clipboards_each_keep_their_own_audio() {
        let orig = ramp(8_000, 1, 8_000);
        let (mut st, _) = wave_state(orig.clone());
        // Clipboard 1 (Ctrl+1): the first 0.1 s; clipboard 3: 0.5..0.75 s.
        st.clip_slot = 0;
        st.doc_mut().unwrap().sel = Some((0.0, 0.1));
        st.edit_copy();
        st.clip_slot = 2;
        st.doc_mut().unwrap().sel = Some((0.5, 0.75));
        st.edit_copy();
        assert_eq!(st.clipboards[0].as_ref().unwrap().frames(), 800);
        assert_eq!(st.clipboards[2].as_ref().unwrap().frames(), 2_000);
        assert!(
            st.clipboards[1].is_none() && st.clipboards[3].is_none() && st.clipboards[4].is_none()
        );
        // Paste from clipboard 1 at the end.
        st.clip_slot = 0;
        st.doc_mut().unwrap().sel = None;
        st.doc_mut().unwrap().cursor = 1.0;
        st.edit_paste();
        assert_eq!(doc(&st).buf.frames(), 8_800);
        assert_eq!(doc(&st).buf.channels[0][8_000..], orig.channels[0][..800]);
        // Clipboard 3 still has its own.
        st.clip_slot = 2;
        st.doc_mut().unwrap().sel = None;
        st.doc_mut().unwrap().cursor = 0.0;
        st.edit_paste();
        assert_eq!(
            doc(&st).buf.channels[0][..2_000],
            orig.channels[0][4_000..6_000]
        );
        // An empty clipboard pastes nothing.
        st.clip_slot = 4;
        let before = doc(&st).buf.frames();
        st.edit_paste();
        assert_eq!(doc(&st).buf.frames(), before);
        // Copy with nothing selected leaves the clipboard as it was.
        st.clip_slot = 0;
        st.doc_mut().unwrap().sel = None;
        st.edit_copy();
        assert_eq!(st.clipboards[0].as_ref().unwrap().frames(), 800);
    }

    #[test]
    fn copying_audio_leaves_text_on_the_system_clipboard() {
        // Windows only reports Ctrl+V while the system clipboard holds
        // text, so each copy puts a note there for Paste to come through.
        let (mut st, _) = wave_state(ramp(8_000, 1, 8_000));
        st.doc_mut().unwrap().sel = Some((0.1, 0.2));
        let mut app = crate::ui::App::headless(st);
        let ctx = egui::Context::default();
        ctx.begin_pass(Default::default());
        app.run_cmd(&ctx, crate::keymap::Cmd::Copy);
        let out = ctx.end_pass();
        assert!(out.platform_output.copied_text.contains("audio copied"));
        assert_eq!(app.st.copies, 1);
        // Nothing selected: nothing copied, the clipboard left alone.
        app.st.doc_mut().unwrap().sel = None;
        ctx.begin_pass(Default::default());
        app.run_cmd(&ctx, crate::keymap::Cmd::Copy);
        assert!(ctx.end_pass().platform_output.copied_text.is_empty());
    }

    #[test]
    fn a_clip_copied_at_another_rate_or_width_pastes_at_the_files() {
        let (mut st, _) = wave_state(ramp(8_000, 2, 8_000));
        st.clipboards[0] = Some(ramp(16_000, 1, 1_600));
        st.clip_slot = 0;
        st.doc_mut().unwrap().cursor = 0.5;
        st.edit_paste();
        let d = doc(&st);
        assert_eq!(d.buf.num_channels(), 2);
        assert!(
            (d.buf.frames() as i64 - 8_800).abs() <= 2,
            "{}",
            d.buf.frames()
        );
    }

    #[test]
    fn adjust_selection_moves_an_edge_one_pixel_and_stays_in_the_file() {
        let (mut st, _) = wave_state(ramp(8_000, 1, 8_000));
        st.doc_mut().unwrap().view = View {
            start: 0.0,
            len: 1.0,
        };
        st.wave_px = 1000.0;
        st.doc_mut().unwrap().sel = Some((0.2, 0.4));
        st.adjust_selection(false, -1.0); // Shift+H
        st.adjust_selection(false, 1.0); // Shift+J
        st.adjust_selection(false, 1.0);
        st.adjust_selection(true, -1.0); // Shift+K
        st.adjust_selection(true, 1.0); // Shift+L
        st.adjust_selection(true, 1.0);
        let (a, b) = doc(&st).sel.unwrap();
        assert!(
            (a - 0.201).abs() < 1e-9 && (b - 0.401).abs() < 1e-9,
            "{a} {b}"
        );
        // Never past the file's end, nor before its start.
        st.doc_mut().unwrap().sel = Some((0.0, 1.0));
        st.adjust_selection(true, 1.0);
        st.adjust_selection(false, -1.0);
        assert_eq!(doc(&st).sel, Some((0.0, 1.0)));
        // No selection: nothing to adjust.
        st.doc_mut().unwrap().sel = None;
        st.adjust_selection(true, 1.0);
        assert_eq!(doc(&st).sel, None);
        // A zero-width editor (never drawn yet) still steps finitely.
        st.wave_px = 0.0;
        st.doc_mut().unwrap().sel = Some((0.2, 0.4));
        st.adjust_selection(true, 1.0);
        assert!(doc(&st).sel.unwrap().1.is_finite());
    }

    #[test]
    fn stop_at_end_of_selection_decides_where_normal_play_stops() {
        use crate::transport::PlayMode;
        let (mut st, _) = wave_state(ramp(8_000, 1, 8_000));
        st.doc_mut().unwrap().sel = Some((0.2, 0.4));
        st.prefs.play_mode = PlayMode::Normal;
        st.prefs.stop_at_sel_end = true;
        assert_eq!(st.play_selection(), Some((0.2, 0.4)));
        st.prefs.stop_at_sel_end = false;
        assert_eq!(st.play_selection(), None, "off: plays on to the end");
        // Loop and Skip always use the selection.
        st.prefs.play_mode = PlayMode::Loop;
        assert_eq!(st.play_selection(), Some((0.2, 0.4)));
        st.prefs.play_mode = PlayMode::Skip;
        assert_eq!(st.play_selection(), Some((0.2, 0.4)));
    }

    #[test]
    fn silence_normalize_fades_reverse_and_invert() {
        let orig = ramp(8_000, 2, 8_000);
        let (mut st, _) = wave_state(orig.clone());
        let sel = |st: &mut State, s: Option<(f64, f64)>| st.doc_mut().unwrap().sel = s;
        // Silence the middle.
        sel(&mut st, Some((0.25, 0.5)));
        st.apply_effect(Effect::Silence);
        let b = &doc(&st).buf;
        assert!(b
            .channels
            .iter()
            .all(|c| c[2_000..4_000].iter().all(|s| *s == 0.0)));
        assert_eq!(b.channels[0][..2_000], orig.channels[0][..2_000]);
        assert_eq!(b.frames(), 8_000);
        assert_eq!(doc(&st).sel, Some((0.25, 0.5)), "the selection stays");
        st.undo();
        // Normalize the whole file to -1 dBFS (the default).
        sel(&mut st, None);
        st.apply_effect(Effect::Normalize);
        let peak = doc(&st).buf.peak();
        assert!(
            (af2_core::time::gain_to_db(peak) + 1.0).abs() < 0.01,
            "{peak}"
        );
        st.undo();
        // Fade in: from silence; fade out: to silence.
        sel(&mut st, Some((0.0, 0.5)));
        st.apply_effect(Effect::FadeIn);
        assert_eq!(doc(&st).buf.channels[0][0], 0.0);
        assert_eq!(doc(&st).buf.channels[0][5_000], orig.channels[0][5_000]);
        sel(&mut st, Some((0.5, 1.0)));
        st.apply_effect(Effect::FadeOut);
        assert!(doc(&st).buf.channels[0][7_999].abs() < 1e-3);
        st.undo();
        st.undo();
        // Reverse and Invert.
        sel(&mut st, Some((0.0, 1.0)));
        st.apply_effect(Effect::Reverse);
        assert_eq!(doc(&st).buf.channels[0][0], orig.channels[0][7_999]);
        st.apply_effect(Effect::Invert);
        assert_eq!(doc(&st).buf.channels[1][0], -orig.channels[1][7_999]);
        st.undo();
        st.undo();
        assert_eq!(*doc(&st).buf, orig);
    }

    #[test]
    fn repeat_last_effect_runs_it_again_with_its_settings() {
        let orig = ramp(8_000, 1, 8_000);
        let (mut st, _) = wave_state(orig.clone());
        // Nothing applied yet: says so and changes nothing.
        crate::ui::repeat_effect(&mut st);
        assert_eq!(*doc(&st).buf, orig);
        st.effect_values.insert(Effect::Amplify, vec![-6.0]);
        st.apply_effect(Effect::Amplify);
        let once = doc(&st).buf.channels[0][100];
        // The setting changed since: Repeat still uses what was applied.
        st.effect_values.insert(Effect::Amplify, vec![12.0]);
        st.mode = Mode::Multitrack;
        crate::ui::repeat_effect(&mut st);
        assert_eq!(st.mode, Mode::Waveform, "it goes to the file");
        let twice = doc(&st).buf.channels[0][100];
        let g = af2_core::time::db_to_gain(-6.0);
        assert!((once - orig.channels[0][100] * g).abs() < 1e-6);
        assert!((twice - once * g).abs() < 1e-6);
        assert_eq!(doc(&st).history.undo_label(), Some("Amplify"));
    }

    #[test]
    fn edits_on_an_empty_file_do_nothing_and_do_not_panic() {
        let (mut st, _) = wave_state(AudioBuffer::new(48_000, 2, 0));
        st.select_all();
        for e in [
            Effect::Silence,
            Effect::Normalize,
            Effect::FadeIn,
            Effect::Reverse,
            Effect::Invert,
        ] {
            st.apply_effect(e);
        }
        st.edit_copy();
        st.edit_cut();
        st.edit_delete("Delete");
        st.edit_crop();
        st.adjust_selection(true, 1.0);
        st.undo();
        st.redo();
        assert_eq!(doc(&st).buf.frames(), 0);
        // A paste into it takes the clipboard.
        st.clipboards[0] = Some(ramp(48_000, 2, 480));
        st.clip_slot = 0;
        st.doc_mut().unwrap().sel = None;
        st.edit_paste();
        assert_eq!(doc(&st).buf.frames(), 480);
    }

    #[test]
    fn repeat_last_effect_runs_a_rack_effect_again() {
        crate::fx::register();
        let buf = AudioBuffer {
            rate: 8_000,
            channels: af2_core::chans(vec![vec![0.5; 800]]),
        };
        let (mut st, _) = wave_state(buf);
        let mut slot = crate::rack::new_slot("af.gain");
        slot.values = crate::fx::defaults("af.gain");
        slot.values[0] = -6.0;
        st.file_chain = vec![slot];
        crate::rack::apply_file_rack(&mut st);
        let once = doc(&st).buf.channels[0][400];
        assert!((once - 0.5 * 0.501).abs() < 0.01, "applied once: {once}");
        assert!(st.last_chain.is_some(), "the rack is remembered");
        crate::ui::repeat_effect(&mut st);
        let twice = doc(&st).buf.channels[0][400];
        assert!((twice - once * 0.501).abs() < 0.01, "applied again: {twice}");
        crate::ui::repeat_effect_adjust(&mut st);
        assert_eq!(st.file_chain.len(), 1, "with changes: back in the rack");
    }

    /// Every effect the Effects menu offers draws its own face in the
    /// Waveform editor's window, leaves the file's rack alone and applies.
    #[test]
    fn the_effects_menu_window_shows_the_effects_own_face() {
        crate::fx::register();
        let (mut st, _) = wave_state(ramp(8_000, 1, 80_000));
        st.file_chain = vec![crate::rack::new_slot("af.gain")];
        let ctx = egui::Context::default();
        let mut seen = 0;
        for (_, list) in crate::fx::catalog() {
            for (id, _) in list {
                if af2_fx::info(&id).is_none() {
                    continue;
                }
                st.fx_pick = Some(id.clone());
                for _ in 0..2 {
                    let _ = ctx.run(egui::RawInput::default(), |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| crate::panels::effects(ui, &mut st));
                    });
                }
                assert_eq!(st.fx_pick.as_deref(), Some(id.as_str()));
                let (vals, _) = &st.fx_values[&id];
                // (Tube Master's meter number, a hidden value, is taken as it is
                // drawn. The noise reducer learns the noise meanwhile, and is
                // told when it has, in whichever frame that falls.)
                let set = |v: &[f32]| -> Vec<f32> {
                    let info = af2_fx::info(&id).unwrap();
                    let keys = info.params.iter().map(|p| p.key == "profile");
                    let shown = crate::fx::controls(&id).iter().zip(keys).map(|(c, learned)| !c.hidden && !learned).collect::<Vec<_>>();
                    shown.iter().zip(v).filter(|(s, _)| **s).map(|(_, v)| *v).collect()
                };
                assert_eq!(set(vals), set(&crate::rack::new_slot(&id).values), "{id}: drawing it changes nothing");
                assert_eq!(st.file_chain.len(), 1, "{id}: the file's rack is untouched");
                seen += 1;
            }
        }
        assert!(seen > 20, "{seen}");
        // The mixer sits with the level effects, and shows both sides.
        let amp = crate::fx::catalog().into_iter().find(|(c, _)| c.starts_with("Amplitude")).unwrap().1;
        assert!(amp.iter().any(|(id, _)| id == "af.channel_mixer"));
        st.fx_pick = Some("af.channel_mixer".into());
        let o = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| crate::panels::effects(ui, &mut st));
        });
        let inverts = o
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Invert"))
            .count();
        assert_eq!(inverts, 4, "two inputs for each of two outputs");
    }

    #[test]
    fn effects_with_no_file_open_say_so() {
        let mut st = State::new();
        st.mode = Mode::Waveform;
        st.current = None;
        let n = st.toasts.len();
        st.apply_effect(Effect::Invert);
        assert!(st.toasts.len() > n && st.toasts.last().unwrap().error);
        assert!(st.last_effect.is_none(), "nothing to repeat");
        st.edit_paste();
        st.edit_copy();
        st.adjust_selection(true, 1.0);
        st.undo();
    }

    #[test]
    fn markers_a_range_selects_its_span_and_a_plain_one_clears_it() {
        let (mut st, _) = wave_state(ramp(8_000, 1, 80_000));
        st.doc_mut().unwrap().view = View {
            start: 0.0,
            len: 2.0,
        };
        st.doc_mut().unwrap().sel = Some((1.0, 1.5));
        st.go_to_marker(6.0, 1.5);
        assert_eq!(doc(&st).sel, Some((6.0, 7.5)));
        assert_eq!(doc(&st).cursor, 6.0);
        let v = doc(&st).view;
        assert!(
            v.start <= 6.0 && 6.0 <= v.start + v.len,
            "scrolled to it: {v:?}"
        );
        st.go_to_marker(3.0, 0.0);
        assert_eq!(doc(&st).sel, None);
        assert_eq!(doc(&st).cursor, 3.0);
        // A marker past the end (a file cut shorter): the playhead stops at the end.
        st.go_to_marker(50.0, 0.0);
        assert_eq!(doc(&st).cursor, 10.0);
    }

    #[test]
    fn spectral_selection_plays_over_its_time_span() {
        let (mut st, _) = wave_state(ramp(8_000, 1, 8_000));
        st.doc_mut().unwrap().sel = Some((0.1, 0.2));
        st.doc_mut()
            .unwrap()
            .spec_sel
            .regions
            .push(crate::spectral_select::Region::Box {
                a: crate::spectral_select::SPoint { t: 0.3, u: 0.2 },
                b: crate::spectral_select::SPoint { t: 0.6, u: 0.5 },
            });
        assert_eq!(crate::spectral_select::time_span(&st), Some((0.3, 0.6)));
        assert_eq!(
            st.selection(),
            Some((0.3, 0.6)),
            "the spectral selection wins"
        );
        st.doc_mut().unwrap().spec_sel.clear();
        assert_eq!(st.selection(), Some((0.1, 0.2)));
    }
}

// ------------------------------------------------------------ the waveform editor, drawn

mod wave_ui {
    use super::*;
    use egui::pos2;

    fn draw(ui: &mut Ui, st: &mut State, caches: &mut crate::ui::Caches, events: Vec<egui::Event>) {
        ui.panel(events, |ui| crate::waveform::editor(ui, st, caches));
    }

    fn click(ui: &mut Ui, st: &mut State, caches: &mut crate::ui::Caches, at: egui::Pos2) {
        draw(ui, st, caches, vec![egui::Event::PointerMoved(at)]);
        draw(ui, st, caches, vec![Ui::press(at, true)]);
        draw(ui, st, caches, vec![Ui::press(at, false)]);
    }

    fn setup(secs: usize) -> (State, crate::ui::Caches, Ui) {
        let (mut st, _) = wave_state(ramp(8_000, 1, 8_000 * secs));
        st.doc_mut().unwrap().spectral = false;
        (st, Default::default(), Ui::new(1000.0, 600.0))
    }

    #[test]
    fn double_click_selects_what_is_in_view() {
        let (mut st, mut caches, mut ui) = setup(10);
        st.doc_mut().unwrap().view = View {
            start: 2.0,
            len: 4.0,
        };
        draw(&mut ui, &mut st, &mut caches, vec![]);
        let at = pos2(500.0, 300.0);
        click(&mut ui, &mut st, &mut caches, at);
        click(&mut ui, &mut st, &mut caches, at);
        draw(&mut ui, &mut st, &mut caches, vec![]);
        let (a, b) = doc(&st).sel.expect("a selection");
        assert!((a - 2.0).abs() < 1e-9 && (b - 6.0).abs() < 1e-9, "{a} {b}");
        // A single click elsewhere clears it again.
        std::thread::sleep(std::time::Duration::from_millis(400));
        click(&mut ui, &mut st, &mut caches, pos2(200.0, 300.0));
        assert_eq!(doc(&st).sel, None);
    }

    #[test]
    fn clicking_a_marker_on_the_ruler_selects_a_range_or_clears() {
        let (mut st, mut caches, mut ui) = setup(10);
        st.doc_mut().unwrap().view = View {
            start: 0.0,
            len: 10.0,
        };
        st.doc_mut().unwrap().markers = vec![marker("plain", 2.0, 0.0), marker("range", 5.0, 2.0)];
        st.doc_mut().unwrap().sel = Some((8.0, 9.0));
        draw(&mut ui, &mut st, &mut caches, vec![]);
        // The ruler runs under the overview (y 24 to 44); 100 px a second.
        click(&mut ui, &mut st, &mut caches, pos2(500.0, 34.0));
        assert_eq!(doc(&st).sel, Some((5.0, 7.0)));
        std::thread::sleep(std::time::Duration::from_millis(400));
        click(&mut ui, &mut st, &mut caches, pos2(200.0, 34.0));
        assert_eq!(doc(&st).sel, None);
        assert!((doc(&st).cursor - 2.0).abs() < 1e-9);
    }

    #[test]
    fn the_editor_draws_empty_tiny_and_odd_files() {
        // Zero frames, one frame, a 0 Hz rate, eight channels, a view
        // zoomed to nothing: drawn without panicking.
        for buf in [
            AudioBuffer::new(48_000, 2, 0),
            AudioBuffer::new(48_000, 1, 1),
            AudioBuffer::new(0, 1, 100),
            ramp(48_000, 8, 4_800),
        ] {
            for spectral in [false, true] {
                let (mut st, _) = wave_state(buf.clone());
                st.doc_mut().unwrap().spectral = spectral;
                let mut caches = crate::ui::Caches::default();
                let mut ui = Ui::new(800.0, 500.0);
                draw(&mut ui, &mut st, &mut caches, vec![]);
                st.doc_mut().unwrap().view = View {
                    start: 0.0,
                    len: 0.0,
                };
                draw(
                    &mut ui,
                    &mut st,
                    &mut caches,
                    vec![egui::Event::PointerMoved(pos2(400.0, 300.0))],
                );
                click(&mut ui, &mut st, &mut caches, pos2(400.0, 300.0));
                st.select_all();
                draw(&mut ui, &mut st, &mut caches, vec![]);
            }
        }
        // And in a panel with no room at all.
        let (mut st, _) = wave_state(ramp(8_000, 2, 8_000));
        let mut caches = crate::ui::Caches::default();
        let mut ui = Ui::new(0.0, 0.0);
        draw(&mut ui, &mut st, &mut caches, vec![]);
    }
}

// ------------------------------------------------------------ saving audio files

mod saving {
    use super::*;
    use af2_io::export::source::source;
    use af2_io::export::{Container, SampleFormat};

    /// Tests that answer the yes/no questions or keep the Save As settings
    /// take turns.
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn turn() -> std::sync::MutexGuard<'static, ()> {
        TURN.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Opens a file written as `o`, inverts it and saves it in place.
    fn edit_and_save(
        test: &str,
        name: &str,
        buf: &AudioBuffer,
        o: af2_io::export::Options,
    ) -> (PathBuf, State) {
        let dir = folder(test);
        let path = dir.join(name);
        write_file(&path, buf, &o);
        let mut st = State::new();
        st.prefs.ask_before_save = false;
        open_and_wait(&mut st, &path);
        st.apply_effect(Effect::Invert);
        assert!(doc(&st).dirty);
        crate::export::save_in_place(&mut st);
        assert!(st.export.job.is_some(), "saving straight away, no dialog");
        assert!(!st.export.open);
        finish_export(&mut st);
        assert!(!doc(&st).dirty, "saved");
        (path, st)
    }

    #[test]
    fn save_writes_back_the_files_own_format_and_depth() {
        let buf = ramp(44_100, 2, 44_100);
        for (name, c, f) in [
            ("a.wav", Container::Wav, SampleFormat::I16),
            ("b.wav", Container::Wav, SampleFormat::U8),
            ("c.wav", Container::Wav, SampleFormat::F32),
            ("d.wav", Container::Wav, SampleFormat::I24),
            ("e.flac", Container::Flac, SampleFormat::I16),
            ("f.flac", Container::Flac, SampleFormat::I24),
        ] {
            let (path, st) = edit_and_save(&format!("in-place-{name}"), name, &buf, opts(c, f));
            let s = source(&path).expect("a file it can read");
            assert_eq!((s.container, s.format), (c, f), "{name}");
            // The edit is in the file, at its rate and width.
            let back = af2_io::decode_file(&path).unwrap();
            assert_eq!(
                (back.rate, back.num_channels(), back.frames()),
                (44_100, 2, 44_100)
            );
            let i = 5_000;
            let tol = if f == SampleFormat::U8 { 0.02 } else { 1e-3 };
            assert!(
                (back.channels[0][i] + buf.channels[0][i]).abs() < tol,
                "{name}: inverted"
            );
            assert_eq!(doc(&st).path.as_deref(), Some(path.as_path()));
            let _ = std::fs::remove_dir_all(path.parent().unwrap());
        }
    }

    #[test]
    fn save_writes_an_mp3_back_at_its_bitrate() {
        use af2_io::export::mp3::{Mp3Mode, Mp3Settings};
        let buf = ramp(44_100, 2, 44_100 * 2);
        for kbps in [96u16, 192] {
            let mut o = opts(Container::Mp3, SampleFormat::I16);
            o.mp3 = Mp3Settings {
                mode: Mp3Mode::Cbr,
                kbps,
                vbr_quality: 2,
            };
            let (path, _) = edit_and_save(&format!("in-place-mp3-{kbps}"), "m.mp3", &buf, o);
            let s = source(&path).unwrap();
            assert_eq!(s.container, Container::Mp3);
            let m = s.mp3.expect("its MP3 settings are read");
            assert_eq!((m.mode, m.kbps), (Mp3Mode::Cbr, kbps));
            let _ = std::fs::remove_dir_all(path.parent().unwrap());
        }
    }

    #[test]
    fn save_of_a_never_saved_file_or_one_it_cannot_write_opens_save_as() {
        let (mut st, _) = wave_state(ramp(8_000, 1, 800));
        crate::export::save_in_place(&mut st);
        assert!(st.export.open && st.export.job.is_none());
        // An Ogg file: no writer, so Save As (with a note).
        let dir = folder("in-place-ogg");
        let p = dir.join("x.ogg");
        std::fs::write(&p, b"not really").unwrap();
        let (mut st, id) = wave_state(ramp(8_000, 1, 800));
        st.docs.iter_mut().find(|d| d.id == id).unwrap().path = Some(p.clone());
        crate::export::save_in_place(&mut st);
        assert!(st.export.open && st.export.job.is_none());
        assert_eq!(
            std::fs::read(&p).unwrap(),
            b"not really",
            "never written over"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ask_before_save_asks_and_no_leaves_the_file_alone() {
        let _t = turn();
        let dir = folder("ask-before-save");
        let path = dir.join("q.wav");
        let buf = ramp(8_000, 1, 8_000);
        write_file(&path, &buf, &opts(Container::Wav, SampleFormat::I16));
        let before = std::fs::read(&path).unwrap();
        let mut st = State::new();
        open_and_wait(&mut st, &path);
        st.apply_effect(Effect::Invert);
        st.prefs.ask_before_save = true;
        std::env::set_var("AF2_AUTO_REPLY", "no");
        crate::export::save_in_place(&mut st);
        assert!(st.export.job.is_none(), "No: not saved");
        assert!(doc(&st).dirty);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::env::set_var("AF2_AUTO_REPLY", "yes");
        crate::export::save_in_place(&mut st);
        std::env::remove_var("AF2_AUTO_REPLY");
        finish_export(&mut st);
        assert!(!doc(&st).dirty);
        assert_ne!(std::fs::read(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Runs `f` with Save As's remembered settings set to `prefs`, putting
    /// back whatever was there before.
    pub fn with_saveas_prefs(prefs: &crate::export::ExportPrefs, f: impl FnOnce()) {
        with_data_files(&["saveas.json", "export.json"], || {
            prefs.save_for(true);
            f()
        })
    }

    /// Draws the export dialog until its `button` shows, then clicks it.
    pub fn click_dialog(st: &mut State, button: &str) {
        let mut ui = Ui::new(1400.0, 1000.0);
        for _ in 0..4 {
            ui.frame(vec![], |ctx| crate::export::show(ctx, st));
        }
        let at = ui
            .find(button)
            .unwrap_or_else(|| panic!("no {button} button: {:?}", ui.texts()));
        ui.frame(vec![egui::Event::PointerMoved(at)], |ctx| {
            crate::export::show(ctx, st)
        });
        ui.frame(vec![Ui::press(at, true)], |ctx| {
            crate::export::show(ctx, st)
        });
        ui.frame(vec![Ui::press(at, false)], |ctx| {
            crate::export::show(ctx, st)
        });
    }

    #[test]
    fn save_as_converts_the_rate_and_channels_and_the_editor_takes_the_result() {
        let _t = turn();
        let dir = folder("save-as-convert");
        let (mut st, id) = wave_state(ramp(48_000, 2, 48_000));
        st.docs.iter_mut().find(|d| d.id == id).unwrap().name = "Take".into();
        let mut prefs = crate::export::ExportPrefs::default();
        prefs.container = Container::Wav;
        prefs.wav.rate = Some(44_100);
        prefs.wav.channels = af2_io::export::ChannelChoice::Mono;
        prefs.wav.format = SampleFormat::I16;
        prefs.folder = Some(dir.clone());
        with_saveas_prefs(&prefs, || {
            crate::export::open_save_as(&mut st);
            click_dialog(&mut st, "Save");
            finish_export(&mut st);
        });
        let path = dir.join("Take.wav");
        let d = doc(&st);
        assert_eq!(
            d.path.as_deref(),
            Some(path.as_path()),
            "the file is now the one saved"
        );
        assert_eq!(d.name, "Take.wav");
        assert_eq!(
            (d.buf.rate, d.buf.num_channels()),
            (44_100, 1),
            "the editor shows what was written"
        );
        assert!(
            (d.buf.frames() as i64 - 44_100).abs() <= 2,
            "{}",
            d.buf.frames()
        );
        assert!(!d.dirty);
        let s = source(&path).unwrap();
        assert_eq!((s.container, s.format), (Container::Wav, SampleFormat::I16));
        // The conversion undoes like an edit.
        st.undo();
        assert_eq!(
            (doc(&st).buf.rate, doc(&st).buf.num_channels()),
            (48_000, 2)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_selection_as_writes_the_part_with_its_markers_and_keeps_the_file() {
        let _t = turn();
        let dir = folder("save-selection");
        let src = dir.join("long.wav");
        let buf = ramp(8_000, 2, 80_000);
        write_file(&src, &buf, &opts(Container::Wav, SampleFormat::I24));
        let mut st = State::new();
        open_and_wait(&mut st, &src);
        st.doc_mut().unwrap().markers = vec![
            marker("before", 1.0, 0.0),
            marker("inside", 3.0, 0.0),
            marker("range", 4.0, 3.0),
            marker("after", 8.0, 0.0),
        ];
        st.doc_mut().unwrap().sel = Some((2.0, 6.0));
        let mut prefs = crate::export::ExportPrefs::default();
        prefs.folder = Some(dir.clone());
        with_saveas_prefs(&prefs, || {
            crate::export::open_save_selection(&mut st);
            assert!(st.export.open);
            click_dialog(&mut st, "Save");
            assert!(
                st.export.job.is_some(),
                "saving: {:?}",
                st.toasts.iter().map(|t| &t.text).collect::<Vec<_>>()
            );
            finish_export(&mut st);
        });
        // The open file is as it was: its name, its path, its audio.
        let d = doc(&st);
        assert_eq!(d.path.as_deref(), Some(src.as_path()));
        assert_eq!(d.buf.frames(), 80_000);
        let part = dir.join("long part.wav");
        let o = af2_io::open_file(&part).expect("the part was written");
        assert_eq!(o.buf.frames(), 32_000);
        assert_eq!(
            source(&part).unwrap().format,
            SampleFormat::I24,
            "the file's format"
        );
        assert!((o.buf.channels[1][0] - buf.channels[1][16_000]).abs() < 1e-4);
        let mut m: Vec<(String, f64, f64)> = o
            .info
            .markers
            .iter()
            .map(|m| {
                (
                    m.name.clone(),
                    (m.time * 1e3).round() / 1e3,
                    (m.length * 1e3).round() / 1e3,
                )
            })
            .collect();
        m.sort_by(|a, b| a.1.total_cmp(&b.1));
        assert_eq!(
            m,
            vec![
                ("inside".to_string(), 1.0, 0.0),
                ("range".to_string(), 2.0, 2.0)
            ],
            "the markers inside, from the part's start"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ------------------------------------------------------------ files in the data folder

/// Runs `f` with the data folder's file `name` free to be written, then
/// puts back what was there (tests touching window.json and the like take
/// turns).
pub fn with_data_file(name: &str, f: impl FnOnce()) {
    with_data_files(&[name], f)
}

/// [`with_data_file`] for several files at once.
pub fn with_data_files(names: &[&str], f: impl FnOnce()) {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _t = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let files: Vec<PathBuf> = names
        .iter()
        .map(|n| crate::state::data_dir().join(n))
        .collect();
    let old: Vec<Option<Vec<u8>>> = files.iter().map(|f| std::fs::read(f).ok()).collect();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    for (file, old) in files.iter().zip(old) {
        match old {
            Some(b) => {
                let _ = std::fs::write(file, b);
            }
            None => {
                let _ = std::fs::remove_file(file);
            }
        }
    }
    if let Err(e) = r {
        std::panic::resume_unwind(e);
    }
}

// ------------------------------------------------------------ preferences

mod prefs {
    use crate::settings::Prefs;
    use serde_json::Value;

    /// Every plain value in the prefs changed to something else: flags
    /// flipped, numbers moved, words replaced.
    fn changed(v: &Value) -> Value {
        match v {
            Value::Bool(b) => Value::Bool(!b),
            Value::Number(n) if n.is_u64() => Value::from(n.as_u64().unwrap() + 1),
            Value::Number(n) if n.is_i64() => Value::from(n.as_i64().unwrap() + 1),
            Value::Number(n) => Value::from(n.as_f64().unwrap() * 0.5 + 1.0),
            Value::String(s) => Value::String(format!("{s}x")),
            Value::Object(m) => {
                Value::Object(m.iter().map(|(k, v)| (k.clone(), changed(v))).collect())
            }
            other => other.clone(),
        }
    }

    #[test]
    fn every_pref_round_trips_through_prefs_json() {
        let def = serde_json::to_value(Prefs::default()).unwrap();
        let Value::Object(fields) = &def else {
            panic!()
        };
        let mut lost = Vec::new();
        for (k, v) in fields {
            let mut one = def.clone();
            let new = changed(v);
            if &new == v {
                continue;
            }
            one[k] = new.clone();
            // Written out and read back, it is the value set. (A changed
            // enum word is not a value the file can hold: skipped.)
            if let Ok(p) = serde_json::from_value::<Prefs>(one.clone()) {
                let back = serde_json::to_value(&p).unwrap();
                let text = serde_json::to_string_pretty(&p).unwrap();
                let again: Prefs = serde_json::from_str(&text).unwrap();
                assert_eq!(again, p, "{k} reads back from the file");
                if back[k] != new {
                    lost.push(k.clone());
                }
            }
        }
        assert!(
            lost.is_empty(),
            "these prefs did not keep their values: {lost:?}"
        );
        // Plainly set ones.
        let mut p = Prefs::default();
        p.stop_at_sel_end = !p.stop_at_sel_end;
        p.ask_before_save = !p.ask_before_save;
        p.autosave_minutes = 7;
        p.backups_keep = 3;
        p.session_folder = Some(std::path::PathBuf::from("C:/x/y"));
        p.session_recent = vec!["C:/a".into(), "C:/b".into()];
        p.live_place = Some([51.5, -0.12]);
        p.firewall = Some(false);
        p.play_mode = crate::transport::PlayMode::Skip;
        p.start_view = crate::settings::StartView::Multitrack;
        p.colors.accent = Some([1, 2, 3]);
        p.skip_update_version = "2.9.9".into();
        let back: Prefs = serde_json::from_str(&serde_json::to_string_pretty(&p).unwrap()).unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn an_older_prefs_file_without_newer_settings_still_loads() {
        let mut p = Prefs::default();
        p.autosave_minutes = 9;
        p.stop_at_sel_end = false;
        let full = serde_json::to_value(&p).unwrap();
        let Value::Object(fields) = &full else {
            panic!()
        };
        let mut broke = Vec::new();
        for (k, v) in fields {
            // Without this setting (a file from before it existed): the rest
            // is kept and it takes its default.
            let mut old = full.clone();
            old.as_object_mut().unwrap().remove(k);
            match serde_json::from_value::<Prefs>(old) {
                Ok(back) => {
                    let b = serde_json::to_value(&back).unwrap();
                    // A one-off marker: a file from before it means "not done
                    // yet", unlike a new install.
                    if k == "jingle_quieter" || k == "backups_on_once" {
                        assert_eq!(b[k], Value::Bool(false));
                        continue;
                    }
                    assert_eq!(
                        b[k],
                        serde_json::to_value(Prefs::default()).unwrap()[k],
                        "{k} defaults"
                    );
                    if k != "autosave_minutes" {
                        assert_eq!(back.autosave_minutes, 9, "without {k}, the rest stays");
                    }
                }
                Err(e) => broke.push(format!("{k}: {e}")),
            }
            // And a setting holding a setting of its own that came later.
            if let Value::Object(inner) = v {
                for ik in inner.keys() {
                    let mut old = full.clone();
                    old[k].as_object_mut().unwrap().remove(ik);
                    if let Err(e) = serde_json::from_value::<Prefs>(old) {
                        broke.push(format!("{k}.{ik}: {e}"));
                    }
                }
            }
        }
        assert!(
            broke.is_empty(),
            "a prefs file missing these would lose every setting: {broke:?}"
        );
        // An empty file, or one with settings this version never heard of.
        let mut p: Prefs = serde_json::from_str("{}").unwrap();
        // (The jingle marker reads as "not done yet" from an old file.)
        assert!(!p.jingle_quieter);
        p.jingle_quieter = true;
        assert!(!p.backups_on_once);
        p.backups_on_once = true;
        assert_eq!(p, Prefs::default());
        let p: Prefs =
            serde_json::from_str(r#"{"autosave_minutes": 5, "some_future_thing": [1, 2]}"#)
                .unwrap();
        assert_eq!(p.autosave_minutes, 5);
    }
}

// ------------------------------------------------------------ the window

mod window {
    use crate::window_memory::{Tracker, WindowMemory};

    fn input(
        outer: egui::Rect,
        inner: egui::Rect,
        maximized: bool,
        minimized: bool,
    ) -> egui::RawInput {
        let mut info = egui::ViewportInfo::default();
        info.outer_rect = Some(outer);
        info.inner_rect = Some(inner);
        info.maximized = Some(maximized);
        info.minimized = Some(minimized);
        info.monitor_size = Some(egui::vec2(2560.0, 1440.0));
        let mut raw = egui::RawInput::default();
        raw.viewports.insert(egui::ViewportId::ROOT, info);
        raw
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h))
    }

    /// One frame of the tracker; the viewport commands it sent.
    fn tick(
        t: &mut Tracker,
        ctx: &egui::Context,
        raw: egui::RawInput,
    ) -> Vec<egui::ViewportCommand> {
        let out = ctx.run(raw, |ctx| t.tick(ctx));
        out.viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.commands.clone())
            .unwrap_or_default()
    }

    #[test]
    fn the_window_comes_back_where_and_as_it_was_left() {
        super::with_data_file("window.json", || {
            let _ = std::fs::remove_file(crate::state::data_dir().join("window.json"));
            let ctx = egui::Context::default();
            let mut t = Tracker::new();
            tick(
                &mut t,
                &ctx,
                input(
                    rect(120.0, 80.0, 1410.0, 930.0),
                    rect(125.0, 110.0, 1400.0, 900.0),
                    false,
                    false,
                ),
            );
            t.flush();
            let m = WindowMemory::load().expect("kept");
            assert_eq!(
                m,
                WindowMemory {
                    x: 120.0,
                    y: 80.0,
                    w: 1400.0,
                    h: 900.0,
                    maximized: false
                }
            );
            // Maximized: the size and place it comes back to are kept.
            tick(
                &mut t,
                &ctx,
                input(
                    rect(0.0, 0.0, 2560.0, 1400.0),
                    rect(0.0, 30.0, 2560.0, 1370.0),
                    true,
                    false,
                ),
            );
            t.flush();
            let m = WindowMemory::load().unwrap();
            assert!(m.maximized);
            assert_eq!((m.x, m.y, m.w, m.h), (120.0, 80.0, 1400.0, 900.0));
            // Minimized: nothing changes.
            tick(
                &mut t,
                &ctx,
                input(
                    rect(-32000.0, -32000.0, 160.0, 28.0),
                    rect(0.0, 0.0, 0.0, 0.0),
                    false,
                    true,
                ),
            );
            t.flush();
            assert_eq!(WindowMemory::load().unwrap(), m);
            // The next run asks to be maximized once the window is up.
            let mut t = Tracker::new();
            let ctx = egui::Context::default();
            let mut asked = false;
            for _ in 0..3 {
                let cmds = tick(
                    &mut t,
                    &ctx,
                    input(
                        rect(120.0, 80.0, 1410.0, 930.0),
                        rect(125.0, 110.0, 1400.0, 900.0),
                        false,
                        false,
                    ),
                );
                asked |= cmds.contains(&egui::ViewportCommand::Maximized(true));
            }
            assert!(asked, "maximized again");
            // A broken or silly file is not used.
            std::fs::write(crate::state::data_dir().join("window.json"), "{\"x\": 1").unwrap();
            assert!(WindowMemory::load().is_none());
            std::fs::write(
                crate::state::data_dir().join("window.json"),
                r#"{"x": 0, "y": 0, "w": 5, "h": 5, "maximized": false}"#,
            )
            .unwrap();
            assert!(WindowMemory::load().is_none());
        });
    }
}

// ------------------------------------------------------------ keys

mod keys {
    use crate::keymap::{Cmd, Keymap};
    use egui::{Key, Modifiers};

    /// What the default keys run for `key` with `mods`.
    fn pressed(key: Key, mods: Modifiers) -> Vec<Cmd> {
        let km = Keymap::default();
        let ctx = egui::Context::default();
        let mut out = Vec::new();
        let raw = egui::RawInput {
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: mods,
            }],
            modifiers: mods,
            ..Default::default()
        };
        let _ = ctx.run(raw, |ctx| out = km.pressed(ctx, false));
        out
    }

    #[test]
    fn the_feature_keys_run_their_commands() {
        let shift = Modifiers::SHIFT;
        let alt = Modifiers::ALT;
        let alt_shift = Modifiers {
            alt: true,
            shift: true,
            ..Default::default()
        };
        let ctrl = Modifiers::COMMAND;
        for (key, mods, want) in [
            (Key::Num1, ctrl, Cmd::Clipboard1),
            (Key::Num2, ctrl, Cmd::Clipboard2),
            (Key::Num3, ctrl, Cmd::Clipboard3),
            (Key::Num4, ctrl, Cmd::Clipboard4),
            (Key::Num5, ctrl, Cmd::Clipboard5),
            (Key::H, shift, Cmd::SelStartLeft),
            (Key::J, shift, Cmd::SelStartRight),
            (Key::K, shift, Cmd::SelEndLeft),
            (Key::L, shift, Cmd::SelEndRight),
            (Key::V, shift, Cmd::StopAtSelectionEnd),
            (Key::Comma, alt, Cmd::NudgeLeft),
            (Key::Period, alt, Cmd::NudgeRight),
            (Key::Comma, alt_shift, Cmd::NudgeLeft5),
            (Key::Period, alt_shift, Cmd::NudgeRight5),
            (Key::ArrowUp, alt, Cmd::CopyClipsUp),
            (Key::ArrowDown, alt, Cmd::CopyClipsDown),
            (Key::R, shift, Cmd::RepeatEffect),
            (
                Key::S,
                Modifiers { alt: true, ..ctrl },
                Cmd::SaveSelectionAs,
            ),
            (Key::Z, ctrl, Cmd::Undo),
            (
                Key::Z,
                Modifiers {
                    shift: true,
                    ..ctrl
                },
                Cmd::Redo,
            ),
        ] {
            assert_eq!(pressed(key, mods), vec![want], "{key:?} {mods:?}");
        }
        // The plain keys are not taken by their shifted neighbours.
        assert_eq!(pressed(Key::V, Modifiers::NONE), vec![Cmd::MoveTool]);
        assert_eq!(pressed(Key::K, ctrl), vec![Cmd::SplitAtPlayhead]);
        assert_eq!(pressed(Key::R, Modifiers::NONE), vec![Cmd::RazorTool]);
    }
}

// ------------------------------------------------------------ the Files panel

mod files {
    use super::*;

    fn draw(ui: &mut Ui, st: &mut State, events: Vec<egui::Event>) {
        ui.panel(events, |ui| crate::files_panel::files(ui, st));
    }

    #[test]
    fn its_buttons_come_in_order_and_midi_clips_are_listed() {
        let mut st = State::new();
        st.add_doc("song.wav".into(), None, ramp(8_000, 1, 8_000));
        let t = st.add_track_kind(af2_core::TrackKind::Midi);
        let id = st.session.alloc_id();
        let mut clip = af2_core::midi::MidiClip::new(id, "Riff", 0.0, 8.0);
        for i in 0..3 {
            clip.notes.push(af2_core::midi::MidiNote {
                pitch: 60 + i,
                start: f64::from(i),
                length: 1.0,
                velocity: 100,
                channel: 0,
                pan: 0.0,
                cents: 0.0,
            });
        }
        st.session.track_mut(t).unwrap().midi.push(clip);
        let track_name = st.session.track_mut(t).unwrap().name.clone();
        let mut ui = Ui::new(500.0, 700.0);
        draw(&mut ui, &mut st, vec![]);
        draw(&mut ui, &mut st, vec![]);
        let texts = ui.texts();
        let at = |t: &str| {
            texts
                .iter()
                .position(|x| x == t)
                .unwrap_or_else(|| panic!("no {t:?} in {texts:?}"))
        };
        let (new_file, new_session, open) = (at("New Audio File"), at("New Session"), at("Open"));
        assert!(new_file < new_session && new_session < open, "{texts:?}");
        let (b1, b2, b3) = (
            ui.find("New Audio File").unwrap(),
            ui.find("New Session").unwrap(),
            ui.find("Open").unwrap(),
        );
        assert!(b1.x < b2.x && b2.x < b3.x, "left to right");
        let row = format!("\u{266a} MIDI {track_name} \u{2022} Riff");
        // One list, no group headings: audio files, then MIDI clips.
        assert!(
            !texts.iter().any(|t| t == "MIDI CLIPS"),
            "no heading: {texts:?}"
        );
        assert!(
            at(&row) > at("song.wav"),
            "MIDI clips after the audio: {texts:?}"
        );
        assert!(
            at("Name") < at("song.wav"),
            "under the column headings: {texts:?}"
        );
        assert!(texts.iter().any(|t| t.starts_with("3 notes")), "{texts:?}");
        assert!(
            texts.iter().any(|t| t == "song.wav"),
            "the file is listed too: {texts:?}"
        );
        // Double-clicking the clip opens it in the Piano Roll.
        let p = ui.find(&row).unwrap();
        for pressed in [true, false, true, false] {
            draw(
                &mut ui,
                &mut st,
                vec![egui::Event::PointerMoved(p), Ui::press(p, pressed)],
            );
        }
        assert_eq!(st.piano_clip, Some(id));
        assert!(st.want_piano);
        assert_eq!(st.mode, Mode::Multitrack);
    }

    #[test]
    fn the_panel_draws_with_nothing_open() {
        let mut st = State::new();
        let mut ui = Ui::new(300.0, 300.0);
        draw(&mut ui, &mut st, vec![]);
        assert!(
            !ui.texts().iter().any(|t| t == "MIDI CLIPS"),
            "no heading without clips"
        );
    }
}

// ------------------------------------------------------------ the Live themes

mod live {
    use crate::theme::Theme;

    /// The longitude where the sun is highest over the equator now, and
    /// the one where it is lowest.
    fn noon_and_midnight() -> (f64, f64) {
        let now = crate::sun::now_unix();
        let mut best = (f64::MIN, 0.0, f64::MAX, 0.0);
        for i in 0..360 {
            let lon = f64::from(i) - 180.0;
            let h = crate::sun::elevation(0.0, lon, now);
            if h > best.0 {
                best.0 = h;
                best.1 = lon;
            }
            if h < best.2 {
                best.2 = h;
                best.3 = lon;
            }
        }
        (best.1, best.3)
    }

    #[test]
    fn live_follows_the_sun_at_the_chosen_place() {
        let day = Theme::mall_pastel_95_live();
        assert!(!day.live.is_empty(), "a Live theme");
        let themes = vec![day.clone(), Theme::mall_pastel_95_night()];
        let (noon, midnight) = noon_and_midnight();
        let mut live = crate::mall_life::Live::default();
        live.place = Some([0.0, noon]);
        let mut th = day.clone();
        assert!(live.step(&mut th, &themes));
        assert!(
            th.live_blended && th.live_mix < 0.01,
            "midday there: the day look ({})",
            th.live_mix
        );
        assert_eq!(th.background, day.background);
        assert_eq!(th.name, day.name);
        // The same theme, chosen for the other side of the world.
        let mut live = crate::mall_life::Live::default();
        live.place = Some([0.0, midnight]);
        let mut th = day.clone();
        assert!(live.step(&mut th, &themes));
        assert!(
            th.live_mix > 0.99,
            "midnight there: the night look ({})",
            th.live_mix
        );
        assert_eq!(th.background, Theme::mall_pastel_95_night().background);
        // Nothing new a moment later: no change.
        assert!(!live.step(&mut th, &themes));
        // A theme that is not live is left alone.
        let mut plain = Theme::default();
        let was = plain.clone();
        assert!(!live.step(&mut plain, &themes));
        assert_eq!(plain, was);
    }
}

// ------------------------------------------------------------ the Multitrack

mod multi {
    use super::*;
    use af2_core::{TrackId, TrackKind};
    use egui::Modifiers;

    /// A Multitrack state with no tracks of its own yet.
    fn empty_session() -> State {
        let mut st = State::new();
        st.session = af2_core::Session::new("T", 48_000, 0);
        st.mode = Mode::Multitrack;
        st
    }

    /// A clip of `buf` on track `t` at `at` seconds (its file open).
    fn clip_of(st: &mut State, t: TrackId, buf: AudioBuffer, at: f64) -> af2_core::ClipId {
        let doc = st.add_doc(format!("c{}.wav", st.docs.len()), None, buf);
        let m = st.media_for_doc(doc).unwrap();
        st.session.add_clip(t, m, at).unwrap()
    }

    fn constant(rate: u32, ch: &[f32], secs: f64) -> AudioBuffer {
        let mut b = AudioBuffer::new(rate, ch.len(), (secs * f64::from(rate)) as usize);
        for (c, v) in b.channels.iter_mut().zip(ch) {
            c.iter_mut().for_each(|s| *s = *v);
        }
        b
    }

    fn rms(b: &AudioBuffer, c: usize) -> f32 {
        let ch = &b.channels[c.min(b.num_channels() - 1)];
        (ch.iter().map(|s| s * s).sum::<f32>() / ch.len().max(1) as f32).sqrt()
    }

    fn solos(st: &State) -> Vec<bool> {
        st.session.tracks.iter().map(|t| t.solo).collect()
    }

    #[test]
    fn master_solo_lights_for_any_solo_and_clears_them_then_solos_all() {
        let mut st = empty_session();
        st.add_track_kind(TrackKind::Audio);
        st.add_track_kind(TrackKind::Audio);
        st.add_track_kind(TrackKind::Bus);
        assert!(!st.any_soloed());
        // One track soloed: the master's S is lit, and a click clears it.
        st.session.tracks[0].solo = true;
        assert!(st.any_soloed());
        st.click_master_solo();
        assert!(st.session.tracks.iter().all(|t| !t.solo));
        // None soloed: a click solos every track.
        st.click_master_solo();
        assert!(st.all_soloed());
        // One undo step each.
        st.undo();
        assert!(!st.any_soloed());
        st.undo();
        assert_eq!(solos(&st), vec![true, false, false]);
    }

    #[test]
    fn a_gathering_bus_pulls_its_tracks_under_it_in_one_undo_step() {
        let mut st = empty_session();
        let a = st.add_track_kind(TrackKind::Audio);
        let b = st.add_track_kind(TrackKind::Audio);
        let c = st.add_track_kind(TrackKind::Audio);
        let bus = st.add_track_kind(TrackKind::Bus);
        let order = |st: &State| st.session.tracks.iter().map(|t| t.id).collect::<Vec<_>>();
        // Route a and c in, then turn Gather on: they move under the bus.
        for t in [a, c] {
            let before = st.session.clone();
            st.session.track_mut(t).unwrap().output = Some(bus);
            st.commit_session("Output", before);
        }
        assert_eq!(order(&st), [a, b, c, bus]);
        let before = st.session.clone();
        st.session.track_mut(bus).unwrap().gather = true;
        st.commit_session("Gather Routed Tracks", before);
        assert_eq!(order(&st), [b, bus, a, c]);
        // Routing b in later puts it with them, in track order.
        let before = st.session.clone();
        st.session.track_mut(b).unwrap().output = Some(bus);
        st.commit_session("Output", before);
        assert_eq!(order(&st), [bus, b, a, c]);
        // One undo puts the order and the routing back together.
        st.undo();
        assert_eq!(order(&st), [b, bus, a, c]);
        assert_eq!(st.session.tracks.iter().find(|t| t.id == b).unwrap().output, None);
        st.undo();
        assert_eq!(order(&st), [a, b, c, bus]);
        assert!(!st.session.tracks.iter().find(|t| t.id == bus).unwrap().gather);
    }

    /// Writes a session with a gathering bus to `AF2_GATHER_DEMO` (a .af2
    /// path), to look at in the app.
    #[test]
    #[ignore]
    fn write_gather_demo() {
        let Ok(path) = std::env::var("AF2_GATHER_DEMO") else { return };
        let mut st = empty_session();
        let names = ["Vocal", "Kick", "Bass", "Snare", "Guitar", "Hi-hat"];
        let ids: Vec<_> = names
            .iter()
            .map(|n| {
                let id = st.add_track_kind(TrackKind::Audio);
                st.session.track_mut(id).unwrap().name = n.to_string();
                id
            })
            .collect();
        let bus = st.add_track_kind(TrackKind::Bus);
        st.session.track_mut(bus).unwrap().name = "Drums".into();
        for k in [1, 3, 5] {
            st.session.track_mut(ids[k]).unwrap().output = Some(bus);
        }
        let before = st.session.clone();
        st.session.track_mut(bus).unwrap().gather = true;
        st.commit_session("Gather Routed Tracks", before);
        st.save_session_to(std::path::PathBuf::from(path));
    }

    #[test]
    fn solo_mute_and_arm_clicks() {
        let mut st = empty_session();
        for _ in 0..3 {
            st.add_track_kind(TrackKind::Audio);
        }
        let bus = st.add_track_kind(TrackKind::Bus);
        let none = Modifiers::NONE;
        let ctrl = Modifiers::COMMAND;
        let ctrl_shift = Modifiers {
            shift: true,
            ..Modifiers::COMMAND
        };
        st.prefs.solo_exclusive = false;
        // A click solos; another adds; Ctrl+click is that one only.
        st.click_solo(0, none);
        st.click_solo(1, none);
        assert_eq!(solos(&st), [true, true, false, false]);
        assert_eq!(st.session.heard(), [true, true, false, false]);
        st.click_solo(2, ctrl);
        assert_eq!(solos(&st), [false, false, true, false]);
        // Exclusive Solo in Settings: a plain click is that one only too.
        st.prefs.solo_exclusive = true;
        st.click_solo(0, none);
        assert_eq!(solos(&st), [true, false, false, false]);
        // A second click unsolos it: everything heard again.
        st.click_solo(0, none);
        assert_eq!(st.session.heard(), [true; 4]);
        // Ctrl+Shift: every track.
        st.click_solo(1, ctrl_shift);
        assert_eq!(solos(&st), [true; 4]);
        st.click_solo(1, ctrl_shift);
        assert_eq!(solos(&st), [false; 4]);
        // Each click is one undo step.
        st.undo();
        assert_eq!(solos(&st), [true; 4]);
        st.redo();

        // Soloing a bus solos what feeds it (by output or by a send).
        st.prefs.solo_exclusive = false;
        st.session.tracks[1].output = Some(bus);
        st.session.tracks[2].sends.push(af2_core::Send::new(bus));
        st.click_solo(3, none);
        assert_eq!(st.session.heard(), [false, true, true, true]);
        st.click_solo(3, none);
        assert_eq!(st.session.heard(), [true; 4]);

        // Mute: one, or with Ctrl+Shift every track.
        st.click_mute(2, none);
        assert_eq!(st.session.heard(), [true, true, false, true]);
        st.click_mute(0, ctrl_shift);
        assert!(st.session.tracks.iter().all(|t| t.mute));
        st.undo();
        assert_eq!(st.session.heard(), [true, true, false, true]);

        // Arm: one, or every track but the buses.
        st.click_arm(1, none);
        assert!(st.session.tracks[1].armed && !st.session.tracks[0].armed);
        st.click_arm(0, ctrl_shift);
        let armed: Vec<bool> = st.session.tracks.iter().map(|t| t.armed).collect();
        assert_eq!(armed, [true, true, true, false]);

        // A track that is not there: nothing happens.
        let before = st.session.clone();
        st.click_solo(99, none);
        st.click_mute(99, ctrl_shift);
        st.click_arm(99, none);
        assert_eq!(st.session, before);
    }

    #[test]
    fn a_send_carries_a_track_to_its_bus_and_muting_the_bus_silences_only_the_send() {
        let mut st = empty_session();
        let t = st.add_track_kind(TrackKind::Audio);
        let bus = st.add_track_kind(TrackKind::Bus);
        clip_of(&mut st, t, constant(48_000, &[0.25], 1.0), 0.0);
        let level = |st: &State| rms(&st.render_mix(0.2, 0.8, false), 0);
        let dry = level(&st);
        assert!(dry > 0.05, "the track plays: {dry}");
        st.session
            .track_mut(t)
            .unwrap()
            .sends
            .push(af2_core::Send::new(bus));
        let wet = level(&st);
        assert!(
            wet > dry * 1.5,
            "the send adds the bus's copy: {dry} -> {wet}"
        );
        st.session.track_mut(bus).unwrap().mute = true;
        assert!(
            (level(&st) - dry).abs() < 1e-3,
            "the bus muted: only the track"
        );
        st.session.track_mut(bus).unwrap().mute = false;
        st.session.track_mut(t).unwrap().sends[0].enabled = false;
        assert!(
            (level(&st) - dry).abs() < 1e-3,
            "a send switched off plays nowhere"
        );
        // Routed to the bus instead of the master: still heard, once.
        st.session.track_mut(t).unwrap().sends.clear();
        st.session.track_mut(t).unwrap().output = Some(bus);
        assert!((level(&st) - dry).abs() < 1e-3);
        st.session.track_mut(bus).unwrap().mute = true;
        assert!(level(&st) < 1e-4, "its bus muted: silent");
    }

    #[test]
    fn swap_stereo_and_split_to_centre_mono_change_what_plays() {
        let mut st = empty_session();
        let t = st.add_track_kind(TrackKind::Audio);
        let c = clip_of(&mut st, t, constant(48_000, &[0.5, 0.0], 1.0), 0.0);
        let mix = |st: &State| {
            let b = st.render_mix(0.2, 0.8, false);
            (rms(&b, 0), rms(&b, 1))
        };
        let (l, r) = mix(&st);
        assert!(l > 0.1 && r < 1e-4, "left only: {l} {r}");
        let set = |st: &mut State, map| {
            let (ti, ci) = st.session.find_clip(c).unwrap();
            st.session.tracks[ti].clips[ci].props.channel_map = Some(map);
        };
        use af2_core::session::ChannelSend;
        // As the track menu's Swap Stereo Channels sets it.
        set(
            &mut st,
            vec![
                ChannelSend {
                    left: 0.0,
                    right: 1.0,
                },
                ChannelSend {
                    left: 1.0,
                    right: 0.0,
                },
            ],
        );
        let (l2, r2) = mix(&st);
        assert!(l2 < 1e-4 && (r2 - l).abs() < 1e-3, "swapped: {l2} {r2}");
        // Split Stereo to Center Mono: half of each on both sides.
        set(
            &mut st,
            vec![
                ChannelSend {
                    left: 0.5,
                    right: 0.5
                };
                2
            ],
        );
        let (l3, r3) = mix(&st);
        assert!(
            (l3 - r3).abs() < 1e-4 && l3 > 0.05,
            "in the middle: {l3} {r3}"
        );
    }

    #[test]
    fn an_otio_copy_keeps_unsaved_takes_and_midi_tracks() {
        let mut st = empty_session();
        let a = st.add_track_kind(TrackKind::Audio);
        // A take with no file yet.
        clip_of(&mut st, a, constant(48_000, &[0.25], 1.0), 0.5);
        let m = st.add_track_kind(TrackKind::Midi);
        let id = st.session.alloc_id();
        let mut clip = af2_core::midi::MidiClip::new(id, "Riff", 2.0, 4.0);
        clip.notes.push(af2_core::midi::MidiNote {
            pitch: 60,
            start: 0.0,
            length: 2.0,
            velocity: 110,
            channel: 0,
            pan: 0.0,
            cents: 0.0,
        });
        st.session.track_mut(m).unwrap().midi.push(clip);
        let dir = std::env::temp_dir().join(format!("af2-otio-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Show.otio");
        let s = crate::session_save::otio_session(&mut st, &path).unwrap();
        af2_interop::otio::export(&s, &path).unwrap();
        // The session itself is untouched.
        assert_eq!(st.session.track_mut(m).unwrap().kind, TrackKind::Midi);
        let back = af2_interop::otio::import(&std::fs::read_to_string(&path).unwrap(), &dir)
            .unwrap()
            .session;
        let clips: usize = back.tracks.iter().map(|t| t.clips.len()).sum();
        assert_eq!(back.tracks.len(), 2, "the audio track and the MIDI one, as audio");
        assert_eq!(clips, 2, "the take and the rendered notes");
        for media in &back.media {
            let p = media.path.as_ref().unwrap();
            assert!(p.is_file(), "{} written beside the .otio", p.display());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_reverb_takes_dry_and_wet_while_it_plays() {
        use af2_fx::effects::{reverb, studio, verb};
        crate::fx::register();
        let mut cases: Vec<(String, Vec<(&str, f32)>, f32, f32)> = Vec::new();
        for kind in 0..verb::KINDS.len() {
            cases.push((verb::ID.into(), vec![("kind", kind as f32)], 100.0, 0.0));
        }
        cases.push((studio::ID.into(), vec![], 100.0, 0.0));
        cases.push((reverb::ID.into(), vec![], 0.0, -120.0));
        for (id, extra, full, off) in cases {
            let mut st = empty_session();
            let a = st.add_track_kind(TrackKind::Audio);
            // Noise: a reverb's low cut takes a steady level out of its tail.
            let mut seed = 7u32;
            let noise: Vec<f32> = (0..48_000 * 3)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    (seed as f32 / u32::MAX as f32 - 0.5) * 0.5
                })
                .collect();
            clip_of(&mut st, a, AudioBuffer { rate: 48_000, channels: vec![af2_core::Chan::from(noise.clone()), af2_core::Chan::from(noise)] }, 0.0);
            let mut slot = crate::rack::new_slot(&id);
            let keys: Vec<&str> = af2_fx::info(&id).unwrap().params.iter().map(|p| p.key).collect();
            let at = |k: &str| keys.iter().position(|x| *x == k).unwrap();
            for (k, v) in &extra {
                slot.values[at(k)] = *v;
            }
            slot.values[at("dry")] = full;
            slot.values[at("wet")] = off;
            st.session.track_mut(a).unwrap().chain.push(slot.clone());
            let ti = st.session.tracks.iter().position(|t| t.id == a).unwrap();
            let af2_engine::Program::Mix(mut m) =
                af2_engine::mix_program(&st.session, &|x| st.media_buffer(x), 48_000)
            else {
                panic!("a mix");
            };
            let dt = 1.0 / 48_000.0;
            let n = 1024;
            let mut o = vec![0.0f32; n * 2];
            let mut t0 = 0.0;
            m.start(0.0);
            let mut run = |m: &mut af2_engine::Mix, blocks: usize| {
                for _ in 0..blocks {
                    o.fill(0.0);
                    m.render(t0, dt, n, &mut o, false);
                    t0 += n as f64 * dt;
                }
                (o.iter().map(|v| v * v).sum::<f32>() / o.len() as f32).sqrt()
            };
            let dry = run(&mut m, 20);
            assert!(dry > 0.05, "{id} {extra:?}: dry only plays ({dry})");
            // Both down while playing: silence.
            slot.values[at("dry")] = off;
            m.set_track_param(ti, 0, &slot.values);
            let none = run(&mut m, 20);
            assert!(none < 1e-3, "{id} {extra:?}: Dry turned down while playing ({none})");
            // Wet up: the reverb's sound.
            slot.values[at("wet")] = full;
            m.set_track_param(ti, 0, &slot.values);
            let wet = run(&mut m, 40);
            assert!(wet > 1e-3 || id == reverb::ID, "{id} {extra:?}: Wet turned up while playing ({wet})");
        }
    }

    #[test]
    fn bounce_track_puts_the_tracks_sound_on_a_new_track() {
        let mut st = empty_session();
        let a = st.add_track_kind(TrackKind::Audio);
        let b = st.add_track_kind(TrackKind::Audio);
        clip_of(&mut st, a, constant(48_000, &[0.25], 1.0), 0.5);
        clip_of(&mut st, b, constant(48_000, &[0.5], 1.0), 0.0);
        st.session.track_mut(a).unwrap().volume_db = -6.0;
        // Nothing picked: says so.
        st.selected_track = None;
        crate::export::bounce_track(&mut st);
        assert!(st.export.job.is_none());
        st.selected_track = Some(a);
        st.session_sel = Some((0.0, 2.0));
        let want = {
            let mut solo = st.session.clone();
            solo.tracks.retain(|t| t.id == a);
            let program = af2_engine::mix_program(&solo, &|m| st.media_buffer(m), 48_000);
            af2_engine::render(program, 48_000, 0.0, 2.0)
        };
        let tracks = st.session.tracks.len();
        crate::export::bounce_track(&mut st);
        finish_export(&mut st);
        assert_eq!(st.session.tracks.len(), tracks + 1, "a new track");
        let nt = st.session.tracks.last().unwrap();
        assert!(nt.name.contains("Bounce"), "{}", nt.name);
        assert_eq!(nt.clips.len(), 1);
        assert_eq!(nt.clips[0].start, 0.0);
        let path = st.docs.last().unwrap().path.clone().unwrap();
        let got = &st.docs.last().unwrap().buf;
        assert_eq!(got.frames(), want.frames());
        assert!(
            (rms(got, 0) - rms(&want, 0)).abs() < 1e-4,
            "the track alone, as it sounded"
        );
        assert!(rms(got, 0) < 0.25 * 0.6, "with its fader");
        // Undo takes the new clip and track away. (Two steps for now: the
        // finished bounce adds the track and the clip as separate steps, in
        // export.rs.)
        st.undo();
        st.undo();
        assert_eq!(st.session.tracks.len(), tracks);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn sessions_set_aside_keep_everything_and_come_back() {
        let mut st = empty_session();
        let t = st.add_track_kind(TrackKind::Audio);
        let c = clip_of(&mut st, t, constant(48_000, &[0.1], 1.0), 3.0);
        st.session.name = "First".into();
        st.session_cursor = 2.5;
        st.session_sel = Some((1.0, 2.0));
        st.selected_clip = Some(c);
        st.session_dirty = true;
        let first = st.sessions.key;
        st.park_front();
        assert!(st.front_is_blank(), "a blank session in front");
        assert_eq!(st.sessions.parked.len(), 1);
        assert!(st.media_docs.is_empty());
        // A second one, then back to the first.
        st.session.name = "Second".into();
        st.session.markers.push(marker("m", 1.0, 0.0));
        st.session_dirty = true;
        st.switch_session(0);
        assert_eq!(st.session.name, "First");
        assert_eq!(st.sessions.key, first);
        assert_eq!(
            (st.session_cursor, st.session_sel, st.selected_clip),
            (2.5, Some((1.0, 2.0)), Some(c))
        );
        assert!(st.session_dirty);
        assert!(
            st.media_buffer(st.session.tracks[0].clips[0].media)
                .is_some(),
            "its audio still plays"
        );
        assert_eq!(st.sessions.parked.len(), 1);
        assert_eq!(st.sessions.parked[0].session.name, "Second");
        // The file a set-aside session plays can't be closed.
        let doc = st.docs[0].id;
        st.close_doc(doc);
        assert!(st.doc_by_id(doc).is_some());
        // Switching to one that is not there does nothing.
        st.switch_session(7);
        assert_eq!(st.session.name, "First");
        // A blank front is dropped, not set aside.
        let mut st = empty_session();
        st.park_front();
        assert!(st.sessions.parked.is_empty());
    }

    #[test]
    fn copy_clips_up_skips_tracks_of_the_other_kind() {
        let mut st = empty_session();
        let a0 = st.add_track_kind(TrackKind::Audio);
        st.add_track_kind(TrackKind::Midi);
        st.add_track_kind(TrackKind::Bus);
        let a3 = st.add_track_kind(TrackKind::Audio);
        let c = clip_of(&mut st, a3, constant(48_000, &[0.1], 1.0), 1.25);
        crate::clip_ops::select(&mut st, vec![c]);
        assert_eq!(
            crate::clip_ops::copy_to_next_track(&mut st, false),
            Some(true)
        );
        let copy = st.selected_clip.unwrap();
        let (ti, ci) = st.session.find_clip(copy).unwrap();
        assert_eq!(
            st.session.tracks[ti].id, a0,
            "over the MIDI track and the bus"
        );
        assert_eq!(st.session.tracks[ti].clips[ci].start, 1.25);
        assert!(st.session.find_clip(c).is_some(), "the original stays");
        st.undo();
        assert!(st.session.find_clip(copy).is_none(), "one undo step");
        // Nothing selected.
        crate::clip_ops::select(&mut st, Vec::new());
        assert_eq!(crate::clip_ops::copy_to_next_track(&mut st, true), None);
    }

    #[test]
    fn nudging_by_five_and_at_odd_zooms() {
        let mut st = empty_session();
        let t = st.add_track_kind(TrackKind::Audio);
        let c = clip_of(&mut st, t, constant(48_000, &[0.1], 1.0), 1.0);
        crate::clip_ops::select(&mut st, vec![c]);
        st.session_view = View {
            start: 0.0,
            len: 10.0,
        };
        st.session_px = 1000.0;
        let start = |st: &State| {
            let (ti, ci) = st.session.find_clip(c).unwrap();
            st.session.tracks[ti].clips[ci].start
        };
        crate::clip_ops::nudge(&mut st, 5.0); // Alt+Shift+.
        assert!((start(&st) - 1.05).abs() < 1e-9);
        crate::clip_ops::nudge(&mut st, -5.0); // Alt+Shift+,
        crate::clip_ops::nudge(&mut st, -1.0); // Alt+,
        assert!((start(&st) - 0.99).abs() < 1e-9);
        // Never before the start.
        for _ in 0..200 {
            crate::clip_ops::nudge(&mut st, -5.0);
        }
        assert_eq!(start(&st), 0.0);
        // A Multitrack never drawn (no width) or zoomed to nothing: finite.
        st.session_px = 0.0;
        crate::clip_ops::nudge(&mut st, 1.0);
        st.session_view.len = 0.0;
        crate::clip_ops::nudge(&mut st, 1.0);
        assert!(start(&st).is_finite());
    }

    #[test]
    fn an_empty_session_survives_every_edit() {
        let mut st = empty_session();
        st.select_all();
        st.split_at_playhead();
        st.delete_clip();
        st.edit_copy();
        st.edit_cut();
        st.edit_paste();
        crate::clip_ops::nudge(&mut st, 1.0);
        crate::clip_ops::duplicate(&mut st);
        assert_eq!(crate::clip_ops::copy_to_next_track(&mut st, true), None);
        crate::ui::zoom_out_full(&mut st);
        crate::ui::zoom_tracks(&mut st, 2.0);
        crate::ui::zoom_selection(&mut st);
        crate::ui::zoom(&mut st, 0.5);
        st.adjust_selection(true, 1.0);
        st.go_to_marker(1.0, 0.0);
        st.undo();
        st.redo();
        crate::export::bounce_track(&mut st);
        let _ = st.render_mix(0.0, 1.0, false);
        assert!(st.session.tracks.is_empty());
    }
}

// ------------------------------------------------------------ session clips

mod session_clips {
    use super::*;
    use af2_core::{MediaItem, Session, TrackKind};

    /// A session file at `rate` holding a one-second tone at `db`.
    fn inner_session(dir: &Path, rate: u32, db: f32) -> PathBuf {
        let wav = dir.join("tone.wav");
        let mut b = AudioBuffer::new(rate, 2, rate as usize);
        for c in 0..2 {
            for (i, x) in b.channels[c].iter_mut().enumerate() {
                *x = 0.25 * (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin();
            }
        }
        af2_io::write_wav(&wav, &b, af2_io::WavFormat::Float32).unwrap();
        let mut s = Session::new("Inner", rate, 0);
        let m = s.alloc_id();
        s.media.push(MediaItem {
            id: m,
            name: "tone".into(),
            path: Some(wav),
            duration: 1.0,
            rate,
            channels: 2,
            ext_id: None,
        });
        let t = s.add_track_of(TrackKind::Audio);
        s.add_clip(t, m, 0.0);
        s.track_mut(t).unwrap().volume_db = db;
        let file = dir.join("Inner.af2");
        std::fs::write(&file, s.to_json()).unwrap();
        file
    }

    /// Runs frames until a toast says `want` (or something went wrong).
    fn wait(st: &mut State, want: &str) {
        let ctx = egui::Context::default();
        let n = st.toasts.len();
        for _ in 0..4000 {
            crate::linked::frame(&ctx, st);
            if st.toasts[n..]
                .iter()
                .any(|t| t.text.contains(want) || t.error)
            {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("never got to {want}");
    }

    fn peak_after(st: &State, from: f64, to: f64) -> f32 {
        st.render_mix(from, to, false).peak()
    }

    #[test]
    fn insert_session_as_clip_places_its_mix_and_follows_its_saves() {
        let dir = folder("session-clip");
        // The other session at another rate than this one.
        let inner = inner_session(&dir, 44_100, -6.0);
        let mut st = State::new();
        st.session = Session::new("Host", 48_000, 0);
        st.mode = Mode::Multitrack;
        st.session_path = Some(dir.join("Host.af2"));
        crate::linked::insert(&mut st, &inner, None, 2.0);
        wait(&mut st, "is in as a session clip");
        assert_eq!(
            st.session.tracks.len(),
            1,
            "on a new track: {:?}",
            st.toasts.iter().map(|t| &t.text).collect::<Vec<_>>()
        );
        let t = &st.session.tracks[0];
        assert_eq!(t.name, "Inner");
        assert_eq!(t.clips.len(), 1);
        let clip = t.clips[0].clone();
        assert_eq!(clip.start, 2.0);
        assert!(st.session.linked.contains_key(&clip.media));
        assert!(peak_after(&st, 0.0, 1.9) < 1e-4, "silent before it");
        let loud = peak_after(&st, 2.1, 2.9);
        assert!(loud > 0.08, "its mix plays: {loud}");
        // One undo step takes it out.
        st.undo();
        assert!(st.session.tracks.is_empty());
        st.redo();
        // The other session saved again, quieter: its clip follows.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut s = Session::from_json(&std::fs::read_to_string(&inner).unwrap()).unwrap();
        s.tracks[0].volume_db = -18.0;
        std::fs::write(&inner, s.to_json()).unwrap();
        crate::linked::check(&mut st);
        wait(&mut st, "updated");
        let quiet = peak_after(&st, 2.1, 2.9);
        assert!(quiet < loud * 0.5, "rendered again: {loud} -> {quiet}");
        let m = st.session.media(clip.media).unwrap();
        let buf = st.media_buffer(clip.media).unwrap();
        assert_eq!(
            m.rate, buf.rate,
            "the clip's file is at the other session's rate, and says so"
        );
        // A session can't hold its own mix.
        let own = st.session_path.clone().unwrap();
        std::fs::write(&own, "{}").unwrap();
        let n = st.toasts.len();
        crate::linked::insert(&mut st, &own, None, 0.0);
        assert!(st.toasts[n..].iter().any(|t| t.error));
        // A file that is not there.
        crate::linked::insert(&mut st, &dir.join("gone.af2"), None, 0.0);
        assert!(st.toasts.last().unwrap().error);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ------------------------------------------------------------ remembered Save As and Export settings

mod remembered {
    use super::*;
    use crate::export::ExportPrefs;
    use af2_io::export::{Container, SampleFormat};

    fn texts_of_dialog(st: &mut State) -> Vec<String> {
        let mut ui = Ui::new(1400.0, 1000.0);
        for _ in 0..3 {
            ui.frame(vec![], |ctx| crate::export::show(ctx, st));
        }
        ui.texts()
    }

    #[test]
    fn save_as_and_export_keep_their_own_settings() {
        with_data_files(&["saveas.json", "export.json"], || {
            let _ = std::fs::remove_file(ExportPrefs::path(true));
            let _ = std::fs::remove_file(ExportPrefs::path(false));
            // Nothing kept yet.
            let (p, had) = ExportPrefs::load_for(true);
            assert!(!had);
            assert_eq!(p, ExportPrefs::default());
            // Exports kept WAV: Save As starts from that until it has its own.
            let mut e = ExportPrefs::default();
            e.container = Container::Wav;
            e.wav.format = SampleFormat::F32;
            e.save_for(false);
            let (p, had) = ExportPrefs::load_for(true);
            assert!(!had, "not Save As's own yet");
            assert_eq!(p.container, Container::Wav);
            // Save As keeps MP3 for itself; exports still WAV.
            let mut s = ExportPrefs::default();
            s.container = Container::Mp3;
            s.mp3.mp3.kbps = 192;
            s.save_for(true);
            let (p, had) = ExportPrefs::load_for(true);
            assert!(had);
            assert_eq!((p.container, p.mp3.mp3.kbps), (Container::Mp3, 192));
            let (p, _) = ExportPrefs::load_for(false);
            assert_eq!(
                (p.container, p.wav.format),
                (Container::Wav, SampleFormat::F32)
            );
            // A new file's Save As opens in the format Save As last used.
            let (mut st, _) = wave_state(ramp(8_000, 1, 800));
            st.docs[0].name = "Untitled 1".into();
            crate::export::open_save_as(&mut st);
            let t = texts_of_dialog(&mut st);
            assert!(t.iter().any(|x| x == "Untitled 1.mp3"), "{t:?}");
            // A FLAC file keeps FLAC, whatever was used last.
            let (mut st, id) = wave_state(ramp(8_000, 1, 800));
            st.docs.iter_mut().find(|d| d.id == id).unwrap().path =
                Some(std::env::temp_dir().join("song.flac"));
            st.docs.iter_mut().find(|d| d.id == id).unwrap().name = "song.flac".into();
            crate::export::open_save_as(&mut st);
            let t = texts_of_dialog(&mut st);
            assert!(t.iter().any(|x| x == "song.flac"), "{t:?}");
            // No settings at all: a new file saves as FLAC.
            let _ = std::fs::remove_file(ExportPrefs::path(true));
            let _ = std::fs::remove_file(ExportPrefs::path(false));
            let (mut st, _) = wave_state(ramp(8_000, 1, 800));
            st.docs[0].name = "Untitled 2".into();
            crate::export::open_save_as(&mut st);
            let t = texts_of_dialog(&mut st);
            assert!(t.iter().any(|x| x == "Untitled 2.flac"), "{t:?}");
        });
    }

    #[test]
    fn old_export_and_save_as_files_still_load() {
        // From before MP3, the recent folders and the mix range existed.
        let old = r#"{
            "container": "Wav",
            "wav": {"rate": 44100, "channels": "Keep", "format": "I16", "dither": false, "flac_level": 5},
            "flac": {"format": "I24"},
            "loudness": "Off",
            "folder": "C:/Music"
        }"#;
        let p: ExportPrefs = serde_json::from_str(old).expect("an old file loads");
        assert_eq!(p.container, Container::Wav);
        assert_eq!(
            (p.wav.rate, p.wav.format, p.wav.dither, p.wav.flac_level),
            (Some(44_100), SampleFormat::I16, false, 5)
        );
        assert_eq!(p.flac.format, SampleFormat::I24);
        assert_eq!(p.wav.mp3, Default::default());
        assert_eq!(p.mp3, ExportPrefs::default().mp3);
        assert!(p.recent.is_empty());
        assert_eq!(p.folder.as_deref(), Some(Path::new("C:/Music")));
        // Every setting left out in turn: still loads.
        let full = serde_json::to_value(ExportPrefs::default()).unwrap();
        let mut broke = Vec::new();
        for k in full.as_object().unwrap().keys() {
            let mut v = full.clone();
            v.as_object_mut().unwrap().remove(k);
            if serde_json::from_value::<ExportPrefs>(v).is_err() {
                broke.push(k.clone());
            }
            // (The custom loudness target is af2-io's, and has had both
            // its values from the start.)
            if let Some(inner) = full[k].as_object().filter(|_| k != "custom") {
                for ik in inner.keys() {
                    let mut v = full.clone();
                    v[k].as_object_mut().unwrap().remove(ik);
                    if serde_json::from_value::<ExportPrefs>(v).is_err() {
                        broke.push(format!("{k}.{ik}"));
                    }
                }
            }
        }
        assert!(
            broke.is_empty(),
            "a file without these would lose every setting: {broke:?}"
        );
    }
}

// ------------------------------------------------------------ autosave and backups

mod autosave {
    use super::*;

    fn walk(d: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    out.extend(walk(&p));
                } else {
                    out.push(p);
                }
            }
        }
        out
    }

    #[test]
    fn a_saved_session_keeps_backups_of_what_it_overwrote() {
        let dir = folder("backups");
        let mut st = State::new();
        st.prefs.backups = true;
        st.prefs.backups_keep = 2;
        let path = dir.join("Song.af2");
        for i in 0..4 {
            st.session.markers = vec![marker(&format!("v{i}"), 1.0, 0.0)];
            st.session_dirty = true;
            st.save_session_to(path.clone());
            assert!(!st.session_dirty);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let now = af2_core::Session::from_json(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(now.markers[0].name, "v3");
        let backups: Vec<PathBuf> = walk(&dir).into_iter().filter(|p| p != &path).collect();
        assert!(
            !backups.is_empty() && backups.len() <= 2,
            "the newest two kept: {backups:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn autosave_writes_a_recovery_copy_when_due_and_saving_clears_it() {
        let dir = folder("autosave");
        let mut st = State::new();
        st.session.name = "Recover me".into();
        st.session.markers.push(marker("m", 2.0, 0.0));
        st.session_dirty = true;
        st.prefs.autosave = true;
        st.prefs.autosave_minutes = 1;
        let key = format!("{:016x}.audfrm", st.sessions.key);
        let copies = || -> Vec<PathBuf> {
            walk(&crate::state::data_dir())
                .into_iter()
                .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy() == key))
                .collect()
        };
        // Not due yet: nothing written.
        st.autosave();
        assert!(copies().is_empty(), "{:?}", copies());
        // Due: a copy of the session.
        st.last_autosave = std::time::Instant::now() - std::time::Duration::from_secs(61);
        st.autosave();
        assert_eq!(copies().len(), 1, "one recovery copy: {:?}", copies());
        // Saved: the recovery copy goes.
        st.prefs.backups = false;
        st.save_session_to(dir.join("Recover me.af2"));
        assert!(copies().is_empty(), "{:?}", copies());
        // Off: nothing written however long it has been.
        st.prefs.autosave = false;
        st.session_dirty = true;
        st.last_autosave = std::time::Instant::now() - std::time::Duration::from_secs(600);
        st.autosave();
        assert!(copies().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ------------------------------------------------------------ a file's markers

mod file_markers {
    use super::*;

    fn times(st: &State) -> Vec<(String, f64, f64)> {
        doc(st)
            .markers
            .iter()
            .map(|m| {
                (
                    m.name.clone(),
                    (m.time * 1e6).round() / 1e6,
                    (m.length * 1e6).round() / 1e6,
                )
            })
            .collect()
    }

    fn m(name: &str, t: f64, l: f64) -> (String, f64, f64) {
        (name.to_string(), t, l)
    }

    /// A 10-second file with a cue at 1, 5 and 8 s and a range 4..7 s.
    fn setup() -> State {
        let (mut st, _) = wave_state(ramp(1_000, 1, 10_000));
        st.doc_mut().unwrap().markers = vec![
            marker("a", 1.0, 0.0),
            marker("r", 4.0, 3.0),
            marker("b", 5.0, 0.0),
            marker("c", 8.0, 0.0),
        ];
        st
    }

    #[test]
    fn markers_move_with_the_audio_and_come_back_on_undo() {
        let mut st = setup();
        let orig = times(&st);
        // Delete 2..3 s: what is after it moves a second earlier.
        st.doc_mut().unwrap().sel = Some((2.0, 3.0));
        st.edit_delete("Delete");
        assert_eq!(
            times(&st),
            vec![
                m("a", 1.0, 0.0),
                m("r", 3.0, 3.0),
                m("b", 4.0, 0.0),
                m("c", 7.0, 0.0)
            ]
        );
        // Delete 3.5..4.5 s: the cue in it goes, the range is a second shorter.
        st.doc_mut().unwrap().sel = Some((3.5, 4.5));
        st.edit_delete("Delete");
        assert_eq!(
            times(&st),
            vec![m("a", 1.0, 0.0), m("r", 3.0, 2.0), m("c", 6.0, 0.0)]
        );
        // Paste a second in at 0.5 s: everything after moves on.
        st.clipboards[0] = Some(ramp(1_000, 1, 1_000));
        st.clip_slot = 0;
        st.doc_mut().unwrap().sel = None;
        st.doc_mut().unwrap().cursor = 0.5;
        st.edit_paste();
        assert_eq!(
            times(&st),
            vec![m("a", 2.0, 0.0), m("r", 4.0, 2.0), m("c", 7.0, 0.0)]
        );
        // Undo walks the markers back with the audio, redo forward again.
        st.undo();
        assert_eq!(
            times(&st),
            vec![m("a", 1.0, 0.0), m("r", 3.0, 2.0), m("c", 6.0, 0.0)]
        );
        st.undo();
        st.undo();
        assert_eq!(times(&st), orig);
        st.redo();
        assert_eq!(times(&st)[1], m("r", 3.0, 3.0));
    }

    #[test]
    fn crop_keeps_the_markers_inside_from_the_new_start() {
        let mut st = setup();
        st.doc_mut().unwrap().sel = Some((4.5, 9.0));
        st.edit_crop();
        assert_eq!(doc(&st).buf.frames(), 4_500);
        assert_eq!(
            times(&st),
            vec![m("r", 0.0, 2.5), m("b", 0.5, 0.0), m("c", 3.5, 0.0)]
        );
        st.undo();
        assert_eq!(times(&st).len(), 4);
    }

    #[test]
    fn an_effect_that_keeps_the_length_leaves_the_markers_alone() {
        let mut st = setup();
        let orig = times(&st);
        st.doc_mut().unwrap().sel = Some((0.0, 6.0));
        st.apply_effect(Effect::Reverse);
        assert_eq!(times(&st), orig);
        // Speed 2x over 0..6 s: what was inside comes twice as close, what
        // was after moves 3 s earlier.
        st.effect_values.insert(Effect::Speed, vec![2.0]);
        st.apply_effect(Effect::Speed);
        let t = times(&st);
        assert!(
            (doc(&st).duration() - 7.0).abs() < 0.01,
            "{}",
            doc(&st).duration()
        );
        assert!(
            (t[0].1 - 0.5).abs() < 0.01 && (t[3].1 - 5.0).abs() < 0.01,
            "{t:?}"
        );
        st.undo();
        assert_eq!(times(&st), orig);
    }

    #[test]
    fn adding_and_editing_a_files_markers_is_an_unsaved_change_that_undoes() {
        let (mut st, _) = wave_state(ramp(1_000, 1, 10_000));
        assert!(!doc(&st).dirty);
        st.doc_mut().unwrap().cursor = 2.0;
        st.add_marker();
        assert!(
            doc(&st).dirty,
            "markers are saved in the file: Save, and closing, ask"
        );
        assert_eq!(doc(&st).markers.len(), 1);
        assert_eq!(doc(&st).history.undo_label(), Some("Add marker"));
        let flow = crate::quit_flow::QuitFlow::start(&st);
        assert!(flow.is_some(), "closing asks about it");
        st.undo();
        assert!(doc(&st).markers.is_empty());
        st.redo();
        assert_eq!(doc(&st).markers[0].time, 2.0);
    }
}

// ------------------------------------------------------------ mixdown focus

#[test]
fn the_mixdown_becomes_the_open_file_even_if_another_file_loads_meanwhile() {
    let dir = folder("mixdown-focus");
    let other = dir.join("session clip.wav");
    let mix = dir.join("Session Mixdown.wav");
    let buf = AudioBuffer::new(48_000, 2, 4_800);
    af2_io::write_wav(&other, &buf, af2_io::WavFormat::Float32).unwrap();
    af2_io::write_wav(&mix, &buf, af2_io::WavFormat::Float32).unwrap();
    let mut st = State::new();
    st.mode = Mode::Waveform;
    // The other file is audio the open session uses.
    st.session.media.push(af2_core::MediaItem {
        id: 7,
        name: "session clip".into(),
        path: Some(other.clone()),
        duration: 0.1,
        rate: 48_000,
        channels: 2,
        ext_id: None,
    });
    // As the mixdown finishing does: the mix is wanted, then the session's
    // clip loads too.
    st.focus_on_load = Some(mix.clone());
    st.current = None;
    st.load_file(mix.clone(), None);
    st.load_file(other.clone(), None);
    for _ in 0..400 {
        st.poll_jobs();
        if st.jobs.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let open = st.doc().and_then(|d| d.path.clone());
    assert_eq!(open.as_deref(), Some(mix.as_path()));
    assert!(st.focus_on_load.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------ automation lanes

mod automation_lanes {
    use super::*;
    use af2_core::automation::{Curve, LaneTarget};

    fn click(ui: &mut Ui, st: &mut State, pos: egui::Pos2, row: egui::Rect) {
        let v = View {
            start: 0.0,
            len: 10.0,
        };
        let draw = |ui: &mut Ui, st: &mut State, ev: Vec<egui::Event>| {
            ui.panel(ev, |u| crate::mixing::lane_overlay(u, st, 0, row, &v, row));
        };
        draw(ui, st, vec![egui::Event::PointerMoved(pos)]);
        draw(ui, st, vec![Ui::press(pos, true)]);
        draw(ui, st, vec![Ui::press(pos, false)]);
    }

    fn idle(ui: &mut Ui, st: &mut State, row: egui::Rect, frames: usize) {
        let v = View {
            start: 0.0,
            len: 10.0,
        };
        for _ in 0..frames {
            ui.panel(vec![], |u| {
                crate::mixing::lane_overlay(u, st, 0, row, &v, row)
            });
        }
    }

    #[test]
    fn a_point_added_by_double_click_ramps_and_the_line_is_drawn_straight() {
        let mut st = State::new();
        st.session.add_track_of(af2_core::TrackKind::Audio);
        st.add_lane(0, LaneTarget::Volume);
        let row = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 112.0));
        let mut ui = Ui::new(1000.0, 200.0);
        idle(&mut ui, &mut st, row, 2);
        // Double-click low at 1 s, then double-click high at 6 s (as one
        // adds points in most editors).
        for x in [100.0, 600.0] {
            let y = if x < 300.0 { 100.0 } else { 10.0 };
            click(&mut ui, &mut st, egui::pos2(x, y), row);
            click(&mut ui, &mut st, egui::pos2(x, y), row);
            idle(&mut ui, &mut st, row, 60);
        }
        let pts = st.session.tracks[0].lanes[0].points.clone();
        assert_eq!(pts.len(), 2, "{pts:?}");
        assert!(
            pts.iter().all(|p| p.curve == Curve::Linear),
            "a double-click that adds a point leaves it a ramp: {pts:?}"
        );
        // Halfway between them the lane (as drawn and as played) is
        // halfway between the two values.
        let mid = st.session.tracks[0].lanes[0].value_at(3.5).unwrap();
        assert!(
            (mid - (pts[0].value + pts[1].value) / 2.0).abs() < 1e-3,
            "{mid} {pts:?}"
        );
        // A double-click on a point already there still makes it hold.
        click(&mut ui, &mut st, egui::pos2(100.0, 100.0), row);
        click(&mut ui, &mut st, egui::pos2(100.0, 100.0), row);
        let pts = &st.session.tracks[0].lanes[0].points;
        assert_eq!(pts.len(), 2);
        assert_eq!(pts[0].curve, Curve::Hold);
    }
}

// ------------------------------------------------------------ track headers

mod track_header {
    use super::*;

    /// A session with one audio track playing a stereo clip, its header
    /// laid out by the Multitrack editor (1600 x 900).
    fn setup() -> (State, crate::ui::Caches, Ui) {
        let mut st = State::new();
        st.mode = Mode::Multitrack;
        let doc = st.add_doc("st.wav".into(), None, ramp(8_000, 2, 16_000));
        let t = st.add_track_kind(af2_core::TrackKind::Audio);
        st.session.tracks.retain(|x| x.id == t);
        st.place_doc(doc, t, 0.0);
        st.session.tracks[0].height = 120.0;
        st.session_view = View {
            start: 0.0,
            len: 10.0,
        };
        (st, crate::ui::Caches::default(), Ui::new(1600.0, 900.0))
    }

    fn frame(ui: &mut Ui, st: &mut State, caches: &mut crate::ui::Caches, ev: Vec<egui::Event>) {
        ui.frame(ev, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |u| crate::multitrack::editor(u, st, caches));
        });
    }

    /// The track row's top, as the editor lays it out.
    fn row_top(st: &State) -> f32 {
        let metro = if st.session.tempo.metronome {
            crate::track_views::METRO_H
        } else {
            0.0
        };
        crate::overview::STRIP_H + 22.0 + metro
    }

    fn right_click(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Default::default(),
        }
    }

    #[test]
    fn right_clicking_an_audio_track_header_offers_swap_and_split_stereo() {
        let (st0, _, _) = setup();
        let top = row_top(&st0);
        let w = st0.prefs.header_w;
        // On the header's free space low down, on the track's name, and
        // on the colour bar (the header's buttons keep their own clicks).
        for at in [
            egui::pos2(w - 30.0, top + 110.0),
            egui::pos2(56.0, top + 13.0),
            egui::pos2(4.0, top + 60.0),
        ] {
            let (mut st, mut caches, mut ui) = setup();
            frame(&mut ui, &mut st, &mut caches, vec![]);
            frame(
                &mut ui,
                &mut st,
                &mut caches,
                vec![egui::Event::PointerMoved(at)],
            );
            frame(&mut ui, &mut st, &mut caches, vec![right_click(at, true)]);
            frame(&mut ui, &mut st, &mut caches, vec![right_click(at, false)]);
            frame(&mut ui, &mut st, &mut caches, vec![]);
            let texts = ui.texts();
            for item in ["Swap Stereo Channels", "Split Stereo to Center Mono"] {
                assert!(
                    texts.iter().any(|t| t == item),
                    "no {item:?} after a right-click at {at:?}: {texts:?}"
                );
            }
            // And it works from there.
            let p = ui.find("Swap Stereo Channels").unwrap();
            frame(
                &mut ui,
                &mut st,
                &mut caches,
                vec![egui::Event::PointerMoved(p)],
            );
            frame(&mut ui, &mut st, &mut caches, vec![Ui::press(p, true)]);
            frame(&mut ui, &mut st, &mut caches, vec![Ui::press(p, false)]);
            let map = st.session.tracks[0].clips[0].props.channel_map.clone();
            assert!(
                map.is_some_and(|m| m[0].right == 1.0),
                "swapped from {at:?}"
            );
        }
    }

    fn click(ui: &mut Ui, st: &mut State, caches: &mut crate::ui::Caches, p: egui::Pos2) {
        frame(ui, st, caches, vec![egui::Event::PointerMoved(p)]);
        frame(ui, st, caches, vec![Ui::press(p, true)]);
        frame(ui, st, caches, vec![Ui::press(p, false)]);
    }

    #[test]
    fn double_clicking_the_colour_bar_opens_the_colour_menu_and_a_swatch_sets_it() {
        let (mut st, mut caches, mut ui) = setup();
        let at = egui::pos2(4.0, row_top(&st) + 60.0);
        frame(&mut ui, &mut st, &mut caches, vec![]);
        click(&mut ui, &mut st, &mut caches, at);
        click(&mut ui, &mut st, &mut caches, at);
        frame(&mut ui, &mut st, &mut caches, vec![]);
        let label = ui
            .last
            .iter()
            .find(|t| t.0 == "Track Colour")
            .map(|t| t.1)
            .unwrap_or_else(|| panic!("no colour menu: {:?}", ui.texts()));
        assert!(ui.texts().iter().any(|t| t == "Custom"));
        // The first swatch, under the heading: the theme's first colour.
        let want = st.theme.track_colors[0];
        let before = st.session.tracks[0].color;
        let pick = if want == before { 1 } else { 0 };
        let want = st.theme.track_colors[pick];
        let swatch = egui::pos2(
            label.left() + 9.0 + 21.0 * pick as f32,
            label.bottom() + 12.0,
        );
        click(&mut ui, &mut st, &mut caches, swatch);
        frame(&mut ui, &mut st, &mut caches, vec![]);
        assert_eq!(st.session.tracks[0].color, want);
        assert!(
            !ui.texts().iter().any(|t| t == "Track Colour"),
            "a pick closes it"
        );
        st.undo();
        assert_eq!(st.session.tracks[0].color, before, "one undoable step");
    }

    #[test]
    fn the_pre_render_button_says_pre_beside_polarity_and_switches_it() {
        let (mut st, mut caches, mut ui) = setup();
        frame(&mut ui, &mut st, &mut caches, vec![]);
        frame(&mut ui, &mut st, &mut caches, vec![]);
        // Spelled "Pre", on the input row with polarity.
        let r = ui
            .last
            .iter()
            .find(|t| t.0 == "Pre")
            .map(|t| t.1)
            .unwrap_or_else(|| panic!("no Pre: {:?}", ui.texts()));
        let input = ui.last.iter().find(|t| t.0 == "In").map(|t| t.1).unwrap();
        assert!(
            (r.center().y - input.center().y).abs() < 3.0,
            "{r:?} {input:?}"
        );
        assert!(!st.session.tracks[0].prerender);
        click(&mut ui, &mut st, &mut caches, r.center());
        assert!(st.session.tracks[0].prerender, "on");
        assert!(!st.session.tracks[0].mute && !st.session.tracks[0].solo);
        click(&mut ui, &mut st, &mut caches, r.center());
        assert!(!st.session.tracks[0].prerender, "and off");
        // Undoable like any track setting.
        st.undo();
        assert!(st.session.tracks[0].prerender);
    }

    /// Where text `t` was drawn last frame between `y0` and `y1`.
    fn find_in(ui: &Ui, t: &str, y0: f32, y1: f32) -> Option<egui::Rect> {
        ui.last
            .iter()
            .find(|x| x.0 == t && x.1.center().y > y0 && x.1.center().y < y1)
            .map(|x| x.1)
    }

    #[test]
    fn mute_solo_and_record_show_their_letters_and_nothing_overlaps_at_any_size() {
        for w in [170.0, 190.0, 210.0, 280.0, 400.0, 560.0] {
            for h in [44.0, 70.0, 120.0] {
                let (mut st, mut caches, mut ui) = setup();
                st.prefs.header_w = w;
                st.session.tracks[0].height = h;
                st.session.tracks[0].name = "Lead vocal, second verse, doubled".into();
                frame(&mut ui, &mut st, &mut caches, vec![]);
                frame(&mut ui, &mut st, &mut caches, vec![]);
                let top = row_top(&st);
                let at = format!("header {w} x {h}");
                let key = |l: &str| {
                    find_in(&ui, l, top, top + 30.0)
                        .unwrap_or_else(|| panic!("no {l} at {at}: {:?}", ui.texts()))
                };
                let (m, s, r) = (key("M"), key("S"), key("R"));
                // Monitor Input is the fourth letter.
                let i = key("I");
                assert!(i.left() > r.right() && i.right() <= w - 11.0, "{at}: {i:?}");
                assert!((i.center().y - r.center().y).abs() < 1.0, "{at}");
                // Mono is spelled out, clear of the pan's value beside it
                // (or, on a one-row header with the room, of the name).
                if h > 60.0 {
                    let mono = find_in(&ui, "Mono", top + 20.0, top + 50.0)
                        .unwrap_or_else(|| panic!("no Mono at {at}: {:?}", ui.texts()));
                    assert!(mono.right() <= w - 11.0, "{at}: {mono:?}");
                    if let Some(pan) = find_in(&ui, "C", top + 20.0, top + 50.0) {
                        assert!(pan.right() + 10.0 <= mono.left(), "{at}: {pan:?} {mono:?}");
                    }
                }
                // Letters, in order, on one row, inside the header.
                assert!(
                    m.center().x < s.center().x && s.center().x < r.center().x,
                    "{at}"
                );
                assert!((m.center().y - r.center().y).abs() < 1.0, "{at}");
                assert!(r.right() <= w, "{at}: {r:?}");
                // The name is cut short with "…" and ends before M's key.
                let name = ui
                    .last
                    .iter()
                    .find(|x| {
                        let shown = x.0.trim_end_matches('\u{2026}');
                        x.0.starts_with('L')
                            && !shown.is_empty()
                            && "Lead vocal, second verse, doubled".starts_with(shown)
                    })
                    .map(|x| (x.0.clone(), x.1))
                    .unwrap_or_else(|| panic!("no name at {at}: {:?}", ui.texts()));
                assert!(
                    name.1.right() <= m.center().x - 8.5 + 0.5,
                    "{at}: the name {name:?} runs under M {m:?}"
                );
                if w < 400.0 {
                    assert!(name.0.ends_with('\u{2026}'), "{at}: {name:?}");
                }
                // The input's name ends before Pre's key.
                if let Some(p) = find_in(&ui, "Pre", top + 30.0, top + h) {
                    let input = ui
                        .last
                        .iter()
                        .find(|x| {
                            (x.1.center().y - p.center().y).abs() < 4.0
                                && x.1.right() < p.left()
                                && x.0.chars().count() > 2
                        })
                        .map(|x| x.1)
                        .unwrap_or_else(|| panic!("no input at {at}: {:?}", ui.texts()));
                    let pre_left = p.center().x - 12.0;
                    assert!(
                        input.right() <= pre_left + 0.5,
                        "{at}: the input {input:?} runs under Pre at {pre_left}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_masters_header_lines_up_with_the_tracks_and_its_mono_folds_the_mix() {
        let (mut st, mut caches, mut ui) = setup();
        st.session.tracks[0].pan = 0.8;
        frame(&mut ui, &mut st, &mut caches, vec![]);
        frame(&mut ui, &mut st, &mut caches, vec![]);
        let top = row_top(&st);
        let hw = st.prefs.header_w;
        let track = find_in(&ui, "Mono", top, top + 60.0).expect("the track's Mono");
        let master = ui
            .last
            .iter()
            .filter(|t| t.0 == "Mono" && t.1.right() < hw)
            .map(|t| t.1)
            .max_by(|a, b| a.top().total_cmp(&b.top()))
            .unwrap();
        assert!(master.top() > track.top() + 100.0, "the Master has its own");
        assert!((master.center().x - track.center().x).abs() < 1.0, "{track:?} {master:?}");
        let sides = |st: &State| {
            let p = af2_engine::mix_program(&st.session, &|m| st.media_buffer(m), 8_000);
            let b = af2_engine::render(p, 8_000, 0.0, 1.0);
            b.channels[0]
                .iter()
                .zip(&b.channels[1])
                .fold((0.0f32, 0.0f32), |(d, l), (x, y)| (d.max((x - y).abs()), l.max(x.abs())))
        };
        assert!(sides(&st).0 > 0.01, "panned: the sides differ");
        click(&mut ui, &mut st, &mut caches, master.center());
        assert!(st.session.master_mono);
        let (diff, level) = sides(&st);
        assert!(diff < 1e-6 && level > 0.01, "one signal: {diff} {level}");
        st.undo();
        assert!(!st.session.master_mono, "one undoable step");
    }

    #[test]
    fn a_short_track_keeps_its_volume_as_a_small_dial_beside_the_letters() {
        let (mut st, mut caches, mut ui) = setup();
        st.prefs.header_w = 260.0;
        st.session.tracks[0].height = 44.0;
        frame(&mut ui, &mut st, &mut caches, vec![]);
        frame(&mut ui, &mut st, &mut caches, vec![]);
        let top = row_top(&st);
        let m = find_in(&ui, "M", top, top + 30.0).expect("M");
        // Left of M: a gap, the pan dial, then the volume dial.
        let vol = egui::pos2(m.center().x - 8.5 - 29.0, m.center().y);
        let mut ev = |e: Vec<egui::Event>| frame(&mut ui, &mut st, &mut caches, e);
        ev(vec![egui::Event::PointerMoved(vol)]);
        ev(vec![Ui::press(vol, true)]);
        for k in 1..=4 {
            ev(vec![egui::Event::PointerMoved(
                vol - egui::vec2(0.0, 10.0 * k as f32),
            )]);
        }
        ev(vec![Ui::press(vol - egui::vec2(0.0, 40.0), false)]);
        assert!(
            st.session.tracks[0].volume_db > 1.0,
            "dragged up: {}",
            st.session.tracks[0].volume_db
        );
    }

    #[test]
    fn clicking_a_track_name_edits_it() {
        let (mut st, mut caches, mut ui) = setup();
        frame(&mut ui, &mut st, &mut caches, vec![]);
        frame(&mut ui, &mut st, &mut caches, vec![]);
        let name = st.session.tracks[0].name.clone();
        let at = ui.find(&name).unwrap_or_else(|| panic!("{:?}", ui.texts()));
        click(&mut ui, &mut st, &mut caches, at);
        frame(&mut ui, &mut st, &mut caches, vec![]);
        let id = egui::Id::new(("track-name-edit", st.session.tracks[0].id)).with("text");
        assert_eq!(ui.ctx.memory(|m| m.focused()), Some(id));
    }
}

// ------------------------------------------------------------ unfolded layers

mod layers {
    use super::*;

    /// One audio track (120 high) with a long clip and a short one lying
    /// on it, in the Multitrack editor (1600 x 900).
    fn setup() -> (State, crate::ui::Caches, Ui) {
        let mut st = State::new();
        st.mode = Mode::Multitrack;
        let a = st.add_doc("under.wav".into(), None, ramp(8_000, 2, 32_000));
        let b = st.add_doc("upper.wav".into(), None, ramp(8_000, 2, 8_000));
        let t = st.add_track_kind(af2_core::TrackKind::Audio);
        st.session.tracks.retain(|x| x.id == t);
        st.place_doc(a, t, 0.0);
        st.place_doc(b, t, 1.0);
        st.session.tracks[0].height = 120.0;
        st.session_view = View {
            start: 0.0,
            len: 10.0,
        };
        (st, crate::ui::Caches::default(), Ui::new(1600.0, 900.0))
    }

    fn frame(ui: &mut Ui, st: &mut State, caches: &mut crate::ui::Caches, ev: Vec<egui::Event>) {
        ui.frame(ev, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |u| crate::multitrack::editor(u, st, caches));
        });
    }

    fn click(ui: &mut Ui, st: &mut State, caches: &mut crate::ui::Caches, p: egui::Pos2) {
        frame(ui, st, caches, vec![egui::Event::PointerMoved(p)]);
        frame(ui, st, caches, vec![Ui::press(p, true)]);
        frame(ui, st, caches, vec![Ui::press(p, false)]);
        frame(ui, st, caches, vec![]);
    }

    fn drag(ui: &mut Ui, st: &mut State, caches: &mut crate::ui::Caches, from: egui::Pos2, to: egui::Pos2) {
        frame(ui, st, caches, vec![egui::Event::PointerMoved(from)]);
        frame(ui, st, caches, vec![Ui::press(from, true)]);
        for k in 1..=6 {
            let p = from + (to - from) * (k as f32 / 6.0);
            frame(ui, st, caches, vec![egui::Event::PointerMoved(p)]);
        }
        frame(ui, st, caches, vec![Ui::press(to, false)]);
        frame(ui, st, caches, vec![]);
    }

    fn names(st: &State) -> Vec<String> {
        st.session.tracks[0].clips.iter().map(|c| c.name.clone()).collect()
    }

    /// The middle of the header's Layers key, if it was drawn.
    fn key(ui: &Ui, st: &State) -> Option<egui::Pos2> {
        let id = egui::Id::new(("af2-layers-key", st.session.tracks[0].id));
        ui.ctx.data(|d| d.get_temp::<egui::Rect>(id)).map(|r| r.center())
    }

    /// Where the clip whose name starts `name` has its title drawn.
    fn title(ui: &Ui, name: &str) -> egui::Pos2 {
        ui.texts()
            .iter()
            .find(|t| t.starts_with(name))
            .and_then(|t| ui.find(t))
            .unwrap_or_else(|| panic!("no {name}: {:?}", ui.texts()))
    }

    #[test]
    fn overlapping_clips_unfold_into_layers_and_dragging_one_down_restacks_it() {
        let (mut st, mut caches, mut ui) = setup();
        assert!(names(&st)[1].starts_with("upper"), "{:?}", names(&st));
        frame(&mut ui, &mut st, &mut caches, vec![]);
        frame(&mut ui, &mut st, &mut caches, vec![]);
        // The header's Layers key unfolds it.
        let chip = key(&ui, &st).expect("no Layers key");
        click(&mut ui, &mut st, &mut caches, chip);
        assert!(st.unfolded(0));
        assert!(st.session.tracks[0].height >= 2.0 * crate::layers::BAND_MIN);
        let texts = ui.texts();
        for t in ["Layer 2 (top)", "Layer 1"] {
            assert!(texts.iter().any(|x| x == t), "no {t}: {texts:?}");
        }
        // Each clip whole, in its own band: the top one above.
        let (up, low) = (title(&ui, "upper"), title(&ui, "under"));
        assert!(up.y < low.y, "upper {up:?} under {low:?}");
        // Down into the bottom band: it goes under the long clip.
        let band = st.session.tracks[0].height / 2.0;
        drag(
            &mut ui,
            &mut st,
            &mut caches,
            up + egui::vec2(10.0, 8.0),
            up + egui::vec2(10.0, 8.0 + band),
        );
        assert!(names(&st)[0].starts_with("upper"), "{:?}", names(&st));
        let start = st.session.tracks[0].clips[0].start;
        assert!((start - 1.0).abs() < 0.05, "kept its time: {start}");
        let (up, low) = (title(&ui, "upper"), title(&ui, "under"));
        assert!(up.y > low.y, "now under: upper {up:?} under {low:?}");
        // One undo puts it back on top.
        st.undo();
        assert!(names(&st)[1].starts_with("upper"), "{:?}", names(&st));
        // Folding gives the track its height back.
        frame(&mut ui, &mut st, &mut caches, vec![]);
        let chip = key(&ui, &st).expect("no Layers key");
        click(&mut ui, &mut st, &mut caches, chip);
        assert!(!st.unfolded(0));
        assert_eq!(st.session.tracks[0].height, 120.0);
    }

    #[test]
    fn a_track_without_overlaps_has_no_layers_button() {
        let (mut st, mut caches, mut ui) = setup();
        st.session.tracks[0].clips[1].start = 6.0;
        frame(&mut ui, &mut st, &mut caches, vec![]);
        frame(&mut ui, &mut st, &mut caches, vec![]);
        assert!(key(&ui, &st).is_none(), "a Layers key with nothing overlapping");
    }
}

// ------------------------------------------------------------ recording over clips

mod recording_over {
    use super::*;
    use crate::state::{silence_under_recording, RecordTarget};

    #[test]
    fn what_is_recorded_over_is_not_heard_until_recording_stops() {
        let mut st = State::new();
        st.mode = Mode::Multitrack;
        let a = st.add_track_kind(af2_core::TrackKind::Audio);
        let b = st.add_track_kind(af2_core::TrackKind::Audio);
        st.session.tracks.retain(|t| t.id == a || t.id == b);
        let d = st.add_doc("old take.wav".into(), None, ramp(8_000, 2, 16_000));
        st.place_doc(d, a, 0.0); // 0..2 s
        st.place_doc(d, a, 3.0); // 3..5 s
        st.place_doc(d, b, 0.0); // on a track not recorded onto
        st.session.tracks[0].clips[0].fade_out = 1.0;
        st.session.tracks[0].armed = true;
        assert!(st.recording_cut().is_none(), "only while recording");
        st.recording_target = Some(RecordTarget::Track(a, 0.5));
        let (tracks, at) = st.recording_cut().expect("recording");
        assert_eq!((tracks.as_slice(), at), (&[a][..], 0.5));
        let heard = silence_under_recording(&st.session, &tracks, at);
        let ca = &heard.tracks[0].clips;
        assert_eq!(ca[0].length, 0.5, "the clip under the recording ends there");
        assert!(ca[0].fade_out <= 0.5);
        assert!(!ca[0].muted);
        assert!(ca[1].muted, "a clip later on is silent too");
        assert_eq!(heard.tracks[1].clips[0], st.session.tracks[1].clips[0]);
        // The session itself is untouched.
        assert_eq!(st.session.tracks[0].clips[0].length, 2.0);
    }

    #[test]
    fn a_reversed_clip_cut_short_keeps_playing_the_same_audio() {
        let mut c = af2_core::Clip {
            id: 1,
            media: 1,
            name: "r".into(),
            start: 1.0,
            offset: 0.25,
            length: 2.0,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            muted: false,
            props: Default::default(),
            ext_id: None,
        };
        c.props.reversed = true;
        let mut s = af2_core::Session::new("s", 8_000, 2);
        let t = s.add_track();
        s.track_mut(t).unwrap().clips.push(c.clone());
        let heard = silence_under_recording(&s, &[t], 2.0);
        let h = &heard.tracks.iter().find(|x| x.id == t).unwrap().clips[0];
        assert_eq!(h.length, 1.0);
        for time in [1.0, 1.5, 1.99] {
            assert!((h.timeline_to_source(time) - c.timeline_to_source(time)).abs() < 1e-9);
        }
    }
}

// ------------------------------------------------------------ getting started

mod getting_started {
    use super::*;

    fn frame(ui: &mut Ui, st: &mut State, ev: Vec<egui::Event>) {
        ui.frame(ev, |ctx| crate::guide::window(ctx, st));
    }

    /// A few frames for the window to size itself and settle.
    fn settle(ui: &mut Ui, st: &mut State) {
        for _ in 0..4 {
            frame(ui, st, vec![]);
        }
    }

    fn click(ui: &mut Ui, st: &mut State, text: &str) {
        let p = ui
            .find(text)
            .unwrap_or_else(|| panic!("no {text:?}: {:?}", ui.texts()));
        frame(ui, st, vec![egui::Event::PointerMoved(p)]);
        frame(ui, st, vec![Ui::press(p, true)]);
        frame(ui, st, vec![Ui::press(p, false)]);
        settle(ui, st);
    }

    #[test]
    fn the_tour_opens_on_first_start_and_skipping_it_is_remembered() {
        let mut st = State::new();
        st.prefs.guide_seen = false;
        crate::guide::on_start(&mut st);
        assert!(st.guide.open && st.guide.tour);
        let mut ui = Ui::new(1400.0, 900.0);
        settle(&mut ui, &mut st);
        assert!(
            ui.texts().iter().any(|t| t == "Welcome to AudiForm 2"),
            "{:?}",
            ui.texts()
        );
        click(&mut ui, &mut st, "Next");
        assert_eq!(st.guide.page, 1);
        assert!(ui.texts().iter().any(|t| t == "The Multitrack editor"));
        click(&mut ui, &mut st, "Back");
        assert_eq!(st.guide.page, 0);
        click(&mut ui, &mut st, "Skip");
        assert!(!st.guide.open);
        assert!(st.prefs.guide_seen, "remembered");
        crate::guide::on_start(&mut st);
        assert!(!st.guide.open, "not shown at the next start");
    }

    #[test]
    fn finishing_the_tour_walks_every_page_to_done() {
        let mut st = State::new();
        st.guide.start_tour();
        let mut ui = Ui::new(1400.0, 900.0);
        settle(&mut ui, &mut st);
        for _ in 1..crate::guide::tour_len() {
            click(&mut ui, &mut st, "Next");
        }
        assert!(ui.texts().iter().any(|t| t == "You're ready"));
        click(&mut ui, &mut st, "Done");
        assert!(!st.guide.open && st.prefs.guide_seen);
    }

    #[test]
    fn help_getting_started_shows_every_topic_and_can_bring_the_tour_back() {
        let mut st = State::new();
        st.prefs.guide_seen = true;
        st.guide.open_guide();
        let mut ui = Ui::new(1400.0, 900.0);
        settle(&mut ui, &mut st);
        let texts = ui.texts();
        for s in crate::guide::SECTIONS {
            assert!(texts.iter().any(|t| t == s.title), "no {}", s.title);
            for tp in s.topics {
                assert!(texts.iter().any(|t| t == tp.title), "no {}", tp.title);
            }
        }
        click(&mut ui, &mut st, "The Piano Roll");
        assert!(
            ui.texts()
                .iter()
                .any(|t| t.starts_with("Double-click a MIDI clip to open it")),
            "{:?}",
            ui.texts()
        );
        click(&mut ui, &mut st, "Show the tour at start-up");
        assert!(!st.prefs.guide_seen, "the tour comes back at start-up");
        click(&mut ui, &mut st, "Take the Tour");
        assert!(st.guide.tour && st.guide.open);
    }
}

#[cfg(test)]
mod silent_tests {
    /// The app's tests run the real engine, but never out loud: the
    /// machine running them (a developer's speakers) hears nothing.
    #[test]
    fn tests_never_play_through_the_speakers() {
        let _st = crate::state::State::new();
        assert!(af2_engine::health::SILENT_OUTPUT.load(std::sync::atomic::Ordering::Relaxed));
    }
}

/// A paste into an empty file shows all of it; Convert to Mono averages;
/// a file a session plays says so instead of closing.
#[test]
fn paste_mono_and_files_in_use() {
    use af2_core::AudioBuffer;
    let mut st = State::new();
    st.engine = None;
    let two = AudioBuffer { rate: 1000, channels: af2_core::chans(vec![vec![0.5; 30_000], vec![0.1; 30_000]]) };
    st.clipboards[st.clip_slot] = Some(two);
    st.new_file(1000, 2);
    st.edit_paste();
    let d = st.doc().unwrap();
    assert_eq!(d.view, crate::state::View::fit(30.0));
    let id = d.id;
    // A paste into a file with sound in it leaves the zoom alone.
    st.doc_mut().unwrap().view = crate::state::View::fit(5.0);
    st.edit_paste();
    assert_eq!(st.doc().unwrap().view, crate::state::View::fit(5.0));

    crate::ui::convert_to_mono(&mut st);
    let t = std::time::Instant::now();
    while st.edit_job.is_some() && t.elapsed().as_secs() < 20 {
        crate::edit_job::poll(&mut st);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let d = st.doc().unwrap();
    assert_eq!(d.buf.num_channels(), 1);
    assert!((d.buf.channels[0][100] - 0.3).abs() < 1e-6);
    st.undo();
    assert_eq!(st.doc().unwrap().buf.num_channels(), 2);

    let track = st.add_track_kind(af2_core::TrackKind::Audio);
    st.place_doc(id, track, 0.0);
    st.doc_mut().unwrap().dirty = false;
    let free = st.add_doc("free.wav".into(), None, AudioBuffer::new(1000, 1, 10));
    assert!(crate::files_panel::close_files(&mut st, vec![id, free]));
    assert!(st.doc_by_id(free).is_none());
    assert!(st.doc_by_id(id).is_some());
    assert_eq!(st.files_ui.in_use, [id]);
}
