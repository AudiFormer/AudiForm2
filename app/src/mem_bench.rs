// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Resource benches, run by hand:
//! `cargo test --release -p audiform2 mem_bench -- --ignored --nocapture
//! --test-threads=1`. They run the whole app headless (as perf_bench.rs
//! does) and print the process's private memory with files and sessions
//! open and closed, the textures alive (count and MB) and uploaded per
//! frame for every theme, and how soon each theme asks to be drawn again
//! when nothing happens (its wake-ups a second). A test profile is used;
//! nothing of the user's is read or written.

#![cfg(test)]

use af2_core::AudioBuffer;

use crate::memstat::private_mb;
use crate::perf_bench::Win;
use crate::state::{Mode, State, View};
use crate::theme::Theme;

const W: f32 = 1920.0;
const H: f32 = 1080.0;

fn synth(secs: f64, seed: u32) -> AudioBuffer {
    let rate = 48_000;
    let n = (secs * rate as f64) as usize;
    let mut b = AudioBuffer::new(rate, 2, n);
    let mut x = seed.wrapping_mul(2_654_435_761).max(1);
    for ch in 0..2 {
        for s in b.channels[ch].iter_mut() {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            *s = ((x as f32 / u32::MAX as f32) * 2.0 - 1.0) * 0.5;
        }
    }
    b
}

/// One frame's uploads, and what is alive after it.
#[derive(Default, Clone, Copy)]
struct Tex {
    uploads: usize,
    upload_mb: f64,
    alive: usize,
    alive_mb: f64,
    repaint_ms: Option<u128>,
}

fn frame(w: &mut Win) -> Tex {
    w.t += 1.0 / 60.0;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(W, H),
        )),
        time: Some(w.t),
        focused: true,
        ..Default::default()
    };
    let app = &mut w.app;
    let out = w.ctx.run(input, |ctx| app.update_ui(ctx));
    let prims = w.ctx.tessellate(out.shapes, out.pixels_per_point);
    std::hint::black_box(prims);
    let mut t = Tex::default();
    for (_, d) in &out.textures_delta.set {
        t.uploads += 1;
        let [x, y] = d.image.size();
        t.upload_mb += (x * y * d.image.bytes_per_pixel()) as f64 / 1048576.0;
    }
    let tm = w.ctx.tex_manager();
    let tm = tm.read();
    for (_, m) in tm.allocated() {
        t.alive += 1;
        t.alive_mb += (m.size[0] * m.size[1] * m.bytes_per_pixel) as f64 / 1048576.0;
    }
    t.repaint_ms = out
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map(|v| v.repaint_delay)
        .filter(|d| *d != std::time::Duration::MAX)
        .map(|d| d.as_millis());
    t
}

fn settle(w: &mut Win) -> Tex {
    let mut t = Tex::default();
    for _ in 0..40 {
        t = frame(w);
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    t
}

fn line(what: &str, t: Tex) {
    eprintln!(
        "{what:<44} private {:7.0} MB   textures {:3} / {:6.1} MB",
        private_mb(),
        t.alive,
        t.alive_mb
    );
}

fn open(w: &mut Win, secs: f64, spectral: bool) -> crate::state::DocId {
    let st = &mut w.app.st;
    let id = st.add_doc("long.wav".into(), None, synth(secs, 7));
    st.current = Some(id);
    st.mode = Mode::Waveform;
    st.doc_mut().unwrap().spectral = spectral;
    id
}

fn session(st: &mut State, tracks: usize) {
    st.new_session(None);
    st.mode = Mode::Multitrack;
    let docs: Vec<_> = (0..4)
        .map(|k| st.add_doc(format!("bench{k}.wav"), None, synth(180.0, k + 1)))
        .collect();
    while st.session.tracks.len() < tracks {
        st.session.add_track();
    }
    st.session.tracks.truncate(tracks);
    let ids: Vec<_> = st.session.tracks.iter().map(|t| t.id).collect();
    for (ti, id) in ids.iter().enumerate() {
        for k in 0..4 {
            let m = st.media_for_doc(docs[(ti + k) % 4]).unwrap();
            st.session
                .add_clip(*id, m, k as f64 * 185.0 + (ti % 3) as f64);
        }
    }
    for t in &mut st.session.tracks {
        t.height = 60.0;
    }
    st.session_view = View::fit(st.session.duration());
}

/// The process's memory through opening and closing files and a session.
#[test]
#[ignore]
fn mem_bench_ram() {
    std::env::set_var("AF2_AUTO_REPLY", "no");
    let mut w = Win::new(Theme::zero_point(), |_| {});
    let t = settle(&mut w);
    line("start (Zero Point, nothing open)", t);
    let base = private_mb();

    for (secs, label) in [(180.0, "3 min"), (1800.0, "30 min")] {
        for spectral in [false, true] {
            let id = open(&mut w, secs, spectral);
            let t = settle(&mut w);
            let tag = if spectral { "+ spectral" } else { "" };
            line(&format!("{label} stereo file open {tag}"), t);
            if spectral {
                // Three 10-second edits near the end (where finding the
                // part changed takes longest).
                let (mut ms, mut diff, mut peaks) = (0.0, 0.0, 0.0);
                for k in 0..3 {
                    let d = w.app.st.doc_mut().unwrap();
                    let mut b = (*d.buf).clone();
                    let at = b.frames() - (k + 2) * 480_000;
                    for c in &mut b.channels {
                        for s in &mut c[at..at + 480_000] {
                            *s *= 0.9;
                        }
                    }
                    let b = std::sync::Arc::new(b);
                    let t0 = std::time::Instant::now();
                    std::hint::black_box(crate::undo_audio::Before::of(&d.buf, &b));
                    diff += t0.elapsed().as_secs_f64() * 1e3 / 3.0;
                    let t0 = std::time::Instant::now();
                    std::hint::black_box(af2_dsp::Peaks::build(&b));
                    peaks += t0.elapsed().as_secs_f64() * 1e3 / 3.0;
                    let b = std::sync::Arc::try_unwrap(b).ok().unwrap();
                    let t0 = std::time::Instant::now();
                    d.set_buffer(&format!("Gain part {k}"), b);
                    ms += t0.elapsed().as_secs_f64() * 1e3 / 3.0;
                }
                eprintln!("    of which finding the part {diff:.1} ms; peaks alone {peaks:.1} ms");
                let t = settle(&mut w);
                line(&format!("{label} after 3 ten-second edits"), t);
                eprintln!("    set_buffer {ms:.1} ms each (with the waveform's peaks)");
                // Three edits of the whole file (undo keeps the audio
                // before each).
                for k in 0..3 {
                    let d = w.app.st.doc_mut().unwrap();
                    let mut b = (*d.buf).clone();
                    for c in &mut b.channels {
                        for s in c.iter_mut() {
                            *s *= 0.9;
                        }
                    }
                    d.set_buffer(&format!("Gain {k}"), b);
                }
                let t = settle(&mut w);
                line(&format!("{label} after 3 whole-file edits"), t);
            }
            w.app.st.close_doc(id);
            let t = settle(&mut w);
            line(&format!("{label} closed"), t);
        }
    }

    session(&mut w.app.st, 32);
    let t = settle(&mut w);
    line("32-track session (4 x 3 min files)", t);
    w.app.st.session_dirty = false;
    w.app.st.close_all_sessions();
    let ids: Vec<_> = w.app.st.docs.iter().map(|d| d.id).collect();
    for id in ids {
        w.app.st.close_doc(id);
    }
    w.app.st.mode = Mode::Waveform;
    let t = settle(&mut w);
    line("session closed", t);
    eprintln!("left over vs start: {:+.0} MB", private_mb() - base);
}

/// Every theme: textures alive, uploads a frame while it runs, and how
/// often it asks to be drawn again with nothing happening.
#[test]
#[ignore]
fn mem_bench_themes() {
    let mut themes = Theme::builtins();
    themes.retain(|t| !crate::theme::is_system(t));
    let mut w = Win::new(Theme::zero_point(), |st| {
        let id = st.add_doc("long.wav".into(), None, synth(180.0, 7));
        st.current = Some(id);
        st.mode = Mode::Waveform;
    });
    settle(&mut w);
    for th in themes {
        let name = th.name.clone();
        w.app.st.show_theme(th);
        for motion in [true, false] {
            w.app.st.prefs.theme_motion = motion;
            settle(&mut w);
            let mut up = 0;
            let mut mb = 0.0;
            let mut last = Tex::default();
            for _ in 0..60 {
                last = frame(&mut w);
                up += last.uploads;
                mb += last.upload_mb;
            }
            let rp = last
                .repaint_ms
                .map_or("none".to_string(), |m| format!("{m} ms"));
            eprintln!(
                "{name:<26} motion {:<3}  alive {:3} / {:6.1} MB   uploads/frame {:4.2} ({:6.2} MB)  repaint {rp}",
                if motion { "on" } else { "off" },
                last.alive,
                last.alive_mb,
                up as f64 / 60.0,
                mb / 60.0,
            );
        }
    }
    let t = frame(&mut w);
    line("after every theme", t);
    // Back to a plain theme for a while: what is still held, by name.
    w.app.st.show_theme(Theme::studio_lite());
    for _ in 0..40 {
        frame(&mut w);
    }
    w.t += 120.0;
    let t = settle(&mut w);
    line("Studio Lite, two minutes on", t);
    let tm = w.ctx.tex_manager();
    let tm = tm.read();
    for (_, m) in tm.allocated() {
        eprintln!(
            "    {:<36} {:>5}x{:<5} {:6.1} MB",
            m.name,
            m.size[0],
            m.size[1],
            (m.size[0] * m.size[1] * m.bytes_per_pixel) as f64 / 1048576.0
        );
    }
}

/// What the idle ticks spend on their own timers.
#[test]
#[ignore]
fn mem_bench_idle_costs() {
    let t = std::time::Instant::now();
    let mut n = 0;
    for _ in 0..20 {
        n += crate::midi_in::inputs().len();
    }
    eprintln!(
        "MIDI input scan: {:.2} ms each ({} ports)",
        t.elapsed().as_secs_f64() * 1e3 / 20.0,
        n / 20
    );
    // A still frame of an idle window (the 250 ms tick), motion off.
    let mut w = Win::new(Theme::zero_point(), |st| {
        st.prefs.theme_motion = false;
    });
    settle(&mut w);
    let t = std::time::Instant::now();
    for _ in 0..60 {
        frame(&mut w);
    }
    eprintln!(
        "idle tick frame (nothing open, motion off): {:.2} ms",
        t.elapsed().as_secs_f64() * 1e3 / 60.0
    );
}

/// A file closed leaves nothing holding its audio (any version of it):
/// not the waveform, the spectrogram, undo, the player or a cache.
#[test]
fn closing_a_file_lets_go_of_its_audio() {
    use std::sync::Arc;
    let mut w = Win::new(Theme::zero_point(), |_| {});
    let id = open(&mut w, 20.0, true);
    for _ in 0..5 {
        frame(&mut w);
    }
    let mut held = vec![Arc::downgrade(&w.app.st.doc().unwrap().buf)];
    for (k, whole) in [(0, false), (1, true), (2, false)] {
        let d = w.app.st.doc_mut().unwrap();
        let mut b = (*d.buf).clone();
        let n = if whole { b.frames() } else { 48_000 };
        for c in &mut b.channels {
            for s in &mut c[..n] {
                *s *= 0.5;
            }
        }
        d.set_buffer(&format!("Gain {k}"), b);
        held.push(Arc::downgrade(&d.buf));
        frame(&mut w);
    }
    // Undo once, so redo holds a step too.
    w.app.st.undo();
    held.push(Arc::downgrade(&w.app.st.doc().unwrap().buf));
    w.app.st.play();
    for _ in 0..5 {
        frame(&mut w);
    }
    w.app.st.stop();
    w.app.st.close_doc(id);
    let t = std::time::Instant::now();
    while held.iter().any(|h| h.strong_count() > 0) && t.elapsed().as_secs() < 5 {
        frame(&mut w);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let left: Vec<usize> = held.iter().map(|h| h.strong_count()).collect();
    assert!(left.iter().all(|&n| n == 0), "still held: {left:?}");
}
