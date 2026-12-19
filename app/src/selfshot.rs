// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! For documentation and the website: `AF2_SCREENSHOT=<file.png>` makes the
//! app photograph its own window a few seconds after start (exact pixels,
//! straight from the renderer), save it, and quit. `AF2_SCREENSHOT_AFTER`
//! sets the delay in seconds (default 6). `AF2_WINDOW=WxH` sets the window's
//! size at start. `AF2_SCREENSHOT_FRAMES=n` saves n frames in a row
//! (`<file>-0.png`, `<file>-1.png`...) instead of one, to catch flicker.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static ASKED: AtomicBool = AtomicBool::new(false);
static TAKEN: AtomicUsize = AtomicUsize::new(0);

/// The window size asked for with `AF2_WINDOW`, if any.
pub fn window_size() -> Option<[f32; 2]> {
    let v = std::env::var("AF2_WINDOW").ok()?;
    let (w, h) = v.split_once('x')?;
    Some([w.trim().parse().ok()?, h.trim().parse().ok()?])
}

/// `AF2_REPAINT_TRACE=1`: every two seconds, what asked for the frames
/// drawn (the code that asked for a repaint, most frames first).
fn repaint_trace(ctx: &egui::Context) {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::Instant;
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("AF2_REPAINT_TRACE").is_some()) {
        return;
    }
    static S: Mutex<Option<(Instant, HashMap<String, u32>)>> = Mutex::new(None);
    let mut s = S.lock().unwrap_or_else(|e| e.into_inner());
    let (start, seen) = s.get_or_insert_with(|| (Instant::now(), HashMap::new()));
    for c in ctx.repaint_causes() {
        *seen.entry(c.to_string()).or_default() += 1;
    }
    if start.elapsed().as_secs_f64() >= 2.0 {
        let mut v: Vec<_> = seen.drain().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        for (k, n) in v.iter().take(8) {
            eprintln!("repaint: {n:5} {k}");
        }
        eprintln!("repaint: --");
        *start = Instant::now();
    }
}

/// `AF2_FRAME_STATS=1`: prints the time to the first frame, then every two
/// seconds the frames drawn and their average and longest gap (the whole
/// frame, drawing and presenting included), for comparing renderers.
fn frame_stats() {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("AF2_FRAME_STATS").is_some()) {
        return;
    }
    // (last frame, window start, frames, longest gap)
    static S: Mutex<Option<(Instant, Instant, u32, Duration)>> = Mutex::new(None);
    let now = Instant::now();
    let mut s = S.lock().unwrap_or_else(|e| e.into_inner());
    match s.as_mut() {
        None => {
            if let Some(t) = crate::STARTED.get() {
                eprintln!(
                    "frames: first after {:.0} ms",
                    t.elapsed().as_secs_f64() * 1e3
                );
            }
            *s = Some((now, now, 0, Duration::ZERO));
        }
        Some((last, start, n, long)) => {
            *long = (*long).max(now - *last);
            *last = now;
            *n += 1;
            let span = now - *start;
            if span >= Duration::from_secs(2) {
                eprintln!(
                    "frames: {n} in {:.1} s, average {:.2} ms, longest {:.1} ms",
                    span.as_secs_f64(),
                    span.as_secs_f64() * 1e3 / f64::from(*n),
                    long.as_secs_f64() * 1e3
                );
                *start = now;
                *n = 0;
                *long = Duration::ZERO;
            }
        }
    }
}

/// Call once per frame with the seconds since start.
pub fn tick(ctx: &egui::Context, since_start: f64) {
    frame_stats();
    repaint_trace(ctx);
    let Ok(path) = std::env::var("AF2_SCREENSHOT") else {
        return;
    };
    let after: f64 = std::env::var("AF2_SCREENSHOT_AFTER")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(6.0);
    // Keep frames coming so the shot is taken on time.
    ctx.request_repaint();
    if since_start >= after && !ASKED.swap(true, Ordering::Relaxed) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
    }
    let shot = ctx.input(|i| {
        i.raw.events.iter().find_map(|e| match e {
            egui::Event::Screenshot { image, .. } => Some(image.clone()),
            _ => None,
        })
    });
    if let Some(img) = shot {
        let frames: usize = std::env::var("AF2_SCREENSHOT_FRAMES")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1)
            .max(1);
        let i = TAKEN.fetch_add(1, Ordering::Relaxed);
        let path = if frames > 1 {
            let p = std::path::Path::new(&path);
            p.with_file_name(format!(
                "{}-{i}.png",
                p.file_stem().and_then(|s| s.to_str()).unwrap_or("shot")
            ))
            .to_string_lossy()
            .into_owned()
        } else {
            path
        };
        let [w, h] = img.size;
        let mut bytes = Vec::with_capacity(w * h * 4);
        for p in &img.pixels {
            bytes.extend_from_slice(&p.to_srgba_unmultiplied());
        }
        if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) {
            let _ = buf.save(&path);
        }
        if i + 1 >= frames {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
        }
    }
}
