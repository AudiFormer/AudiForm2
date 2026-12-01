// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Whole-window frame-time benches, run by hand:
//! `cargo test --release -p audiform2 perf_bench -- --ignored --nocapture
//! --test-threads=1`. Each runs headless frames of the whole app
//! (`App::update_ui`, then tessellation: the CPU side of a frame) at 60
//! frames a second of app time and prints the times per scene: every
//! built-in theme over a waveform, the animated ones on their own, an idle
//! frame, the Waveform editor with a long file and its spectrogram, and a
//! large Multitrack. A test profile is used; nothing of the user's is read
//! or written.

#![cfg(test)]

use std::time::Instant;

use af2_core::AudioBuffer;

use crate::state::{Mode, State, View};
use crate::theme::Theme;
use crate::ui::App;

const W: f32 = 1920.0;
const H: f32 = 1080.0;

fn synth(secs: f64, seed: u32) -> AudioBuffer {
    let rate = 48_000;
    let n = (secs * rate as f64) as usize;
    let mut b = AudioBuffer::new(rate, 2, n);
    let mut x = seed.wrapping_mul(2_654_435_761).max(1);
    for ch in 0..2 {
        for (i, s) in b.channels[ch].iter_mut().enumerate() {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let noise = (x as f32 / u32::MAX as f32) * 2.0 - 1.0;
            let env = 0.5 + 0.5 * ((i as f32 / rate as f32) * 0.7 + ch as f32).sin();
            *s = noise * env * 0.6;
        }
    }
    b
}

pub(crate) struct Win {
    pub ctx: egui::Context,
    pub app: App,
    pub t: f64,
}

pub(crate) struct Times {
    pub layout: f64,
    pub tess: f64,
    pub repaint: std::time::Duration,
}

impl Win {
    pub fn new(theme: Theme, setup: impl FnOnce(&mut State)) -> Win {
        let mut st = State::new();
        st.prefs.splashes = false;
        st.prefs.theme_motion = true;
        // Not the 240-a-second cap: a sleep, not work.
        st.prefs.low_latency = false;
        st.visuals_mode = 1;
        setup(&mut st);
        st.show_theme(theme);
        let ctx = egui::Context::default();
        st.theme.apply(&ctx);
        st.theme_changed = false;
        Win {
            ctx,
            app: App::headless(st),
            t: 100.0,
        }
    }

    pub fn frame(&mut self) -> Times {
        self.t += 1.0 / 60.0;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(W, H),
            )),
            time: Some(self.t),
            focused: true,
            ..Default::default()
        };
        let app = &mut self.app;
        let t0 = Instant::now();
        let out = self.ctx.run(input, |ctx| app.update_ui(ctx));
        let t1 = Instant::now();
        let prims = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        let t2 = Instant::now();
        std::hint::black_box(prims);
        let repaint = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(std::time::Duration::MAX, |v| v.repaint_delay);
        Times {
            layout: (t1 - t0).as_secs_f64() * 1e3,
            tess: (t2 - t1).as_secs_f64() * 1e3,
            repaint,
        }
    }
}

fn report(name: &str, ts: &[Times]) {
    let stat = |mut v: Vec<f64>| {
        v.sort_by(|a, b| a.total_cmp(b));
        let n = v.len();
        (
            v.iter().sum::<f64>() / n as f64,
            v[n / 2],
            v[(n * 95 / 100).min(n - 1)],
        )
    };
    let (lm, lmed, _) = stat(ts.iter().map(|t| t.layout).collect());
    let (tm, _, _) = stat(ts.iter().map(|t| t.tess).collect());
    let (all, _, p95) = stat(ts.iter().map(|t| t.layout + t.tess).collect());
    let rp = ts.last().map(|t| t.repaint).unwrap_or_default();
    let rp = if rp == std::time::Duration::MAX {
        "none".to_string()
    } else {
        format!("{} ms", rp.as_millis())
    };
    eprintln!(
        "{name:<40} total {all:6.2} ms (p95 {p95:6.2})  ui {lm:6.2} (med {lmed:6.2})  tess {tm:5.2}  repaint {rp}"
    );
}

fn run(w: &mut Win, warm: usize, n: usize, mut each: impl FnMut(&mut Win, usize)) -> Vec<Times> {
    for _ in 0..warm {
        w.frame();
    }
    (0..n)
        .map(|i| {
            each(w, i);
            w.frame()
        })
        .collect()
}

fn wave_file(st: &mut State, secs: f64) {
    let id = st.add_doc("long.wav".into(), None, synth(secs, 7));
    st.current = Some(id);
    st.mode = Mode::Waveform;
}

fn warm_pictures(w: &mut Win) {
    // Pictures and wind layers are made on worker threads: let them land.
    for _ in 0..40 {
        w.frame();
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

fn windy() -> Theme {
    Theme {
        name: "Analog (wind bench)".into(),
        wind: 0.6,
        ..Theme::analog()
    }
}

/// Every built-in theme over a 3-minute file, the animation running.
#[test]
#[ignore]
fn perf_bench_themes() {
    let mut themes = Theme::builtins();
    themes.retain(|t| !crate::theme::is_system(t));
    themes.push(windy());
    for th in themes {
        let name = th.name.clone();
        let mut w = Win::new(th, |st| wave_file(st, 180.0));
        warm_pictures(&mut w);
        let ts = run(&mut w, 10, 180, |_, _| {});
        report(&name, &ts);
    }
    // Undercurrent as the wgpu renderer draws it (above: the CPU picture
    // drawn under OpenGL).
    let mut w = Win::new(Theme::undercurrent(), |st| wave_file(st, 180.0));
    crate::caustics::pretend_gpu(&w.ctx);
    warm_pictures(&mut w);
    let ts = run(&mut w, 10, 180, |_, _| {});
    report("Undercurrent (wgpu shader)", &ts);
}

/// The Live theme at dusk, blending, with the sun moving each frame.
#[test]
#[ignore]
fn perf_bench_live_blend() {
    let night = Theme::mall_pastel_95_night();
    let day = Theme::mall_pastel_95();
    let n = 2000;
    let t = Instant::now();
    for i in 0..n {
        let h = -12.0 + 24.0 * (i as f64 / n as f64);
        std::hint::black_box(crate::mall_life::blend_at(&day, &night, h));
    }
    eprintln!(
        "blend_at: {:.1} us each",
        t.elapsed().as_secs_f64() * 1e6 / n as f64
    );
    let th = Theme::mall_pastel_95_live();
    let mut w = Win::new(th, |st| wave_file(st, 180.0));
    warm_pictures(&mut w);
    let ts = run(&mut w, 10, 180, |_, _| {});
    report("Live, steady sun", &ts);
}

/// The same frame again and again with the theme's motion off.
#[test]
#[ignore]
fn perf_bench_idle() {
    for th in [
        Theme::zero_point(),
        Theme::studio_lite(),
        Theme::mall_pastel_95(),
    ] {
        let name = th.name.clone();
        let mut w = Win::new(th, |st| {
            wave_file(st, 180.0);
            st.prefs.theme_motion = false;
        });
        warm_pictures(&mut w);
        let ts = run(&mut w, 10, 120, |_, _| {});
        report(&format!("idle, motion off: {name}"), &ts);
        w.app.st.prefs.theme_motion = true;
        let ts = run(&mut w, 10, 120, |_, _| {});
        report(&format!("idle, motion on: {name}"), &ts);
    }
}

/// A 30-minute file, still, scrolled and zoomed, with its spectrogram.
#[test]
#[ignore]
fn perf_bench_waveform() {
    for spectral in [false, true] {
        let tag = if spectral { "spectral" } else { "wave" };
        let mut w = Win::new(Theme::zero_point(), |st| {
            wave_file(st, 1800.0);
            st.doc_mut().unwrap().spectral = spectral;
        });
        warm_pictures(&mut w);
        let ts = run(&mut w, 5, 120, |_, _| {});
        report(&format!("{tag}: 30 min file, still"), &ts);
        let ts = run(&mut w, 0, 120, |w, _| {
            let d = w.app.st.doc_mut().unwrap();
            d.view = View {
                start: 300.0 + d.view.start.max(0.0) % 600.0 + 0.5,
                len: 60.0,
            };
        });
        report(&format!("{tag}: scroll (60 s view)"), &ts);
        let ts = run(&mut w, 0, 120, |w, i| {
            let d = w.app.st.doc_mut().unwrap();
            let f = if i < 60 { 0.9 } else { 1.0 / 0.9 };
            d.view = View {
                start: d.view.start,
                len: (d.view.len * f).clamp(1.0, 1800.0),
            };
        });
        report(&format!("{tag}: zoom"), &ts);
    }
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

/// 32 tracks of 4 clips each in the whole window, still and scrolling.
#[test]
#[ignore]
fn perf_bench_multitrack() {
    for th in [Theme::zero_point(), Theme::mall_pastel_95()] {
        let name = th.name.clone();
        let mut w = Win::new(th, |st| session(st, 32));
        warm_pictures(&mut w);
        let ts = run(&mut w, 5, 120, |_, _| {});
        report(&format!("multitrack 32x4, still: {name}"), &ts);
        let ts = run(&mut w, 0, 120, |w, _| {
            let lim = w.app.st.session_limits();
            let px = w.app.st.session_px as f64;
            w.app.st.session_view = View {
                start: w.app.st.session_view.start % 400.0,
                len: 60.0,
            };
            w.app.st.session_view.pan_px(25.0, px, &lim);
        });
        report(&format!("multitrack 32x4, scroll: {name}"), &ts);
    }
}
