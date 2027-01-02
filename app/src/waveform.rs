// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Waveform editor: one file, every channel stacked, an overview bar,
//! a time ruler with markers, and an optional spectral display under the
//! waveform. Drag to select time (or drag a selection edge), click to
//! place the playhead (not while playing: then only the ruler moves it).
//! The ruler, the start marker and middle-button panning are in
//! [`crate::ruler`].
//!
//! Wheel (the full table is [`crate::zoom::wheel_action`]): over the
//! waveform and the spectrum it zooms time (around the pointer or the
//! playhead, per the zoom preferences; or scrolls when wheel zoom is off);
//! over the ruler and the overview it always zooms at the pointer;
//! Shift+wheel scrolls in time (over the ruler it zooms); Ctrl+wheel
//! always zooms time; Alt+wheel zooms the waveform's amplitude (display
//! only, twice per notch, up to 16x). Over the dB ruler at the
//! waveform's right edge the wheel (plain or Alt) zooms the amplitude in
//! 3 dB steps (0, -3, -6 ... dB at the top of the lane), and out past
//! 0 dB (+3 ... +12 dB at the top) to show the headroom above full scale. Over the spectrum's frequency scale
//! the wheel zooms the frequencies at the pointer, and dragging the scale
//! slides through the frequencies when zoomed in; a right-click on the
//! spectrum offers its zoom, scale and resolution.
//!
//! Each channel's name at the right of its lane (L, R, C, LFE...) is a
//! switch: click to switch the channel off or on, Alt+click or Ctrl+click to keep it
//! alone (again for every channel). See [`crate::wave_channels`].

use egui::{pos2, vec2, Align2, Color32, FontId, Mesh, Pos2, Rect, Rounding, Sense, Shape, Stroke};

use crate::i18n::tr;
use crate::state::{State, View};
use crate::theme::{c, ca, Theme};
use crate::ui::Caches;
use af2_dsp::Peaks;

#[derive(Debug, Clone, Copy)]
pub enum WaveDrag {
    Select { anchor: f64 },
    /// The overview's window: by its body (seconds from its start to the
    /// grab), or by an end (zooms, the other end staying put).
    Overview(OverGrab),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OverGrab {
    Body(f64),
    Left,
    Right,
}

/// What a press at `x` on the overview takes: an end within 10 px (the
/// nearer one), the window's body, or (outside it) the window centred
/// there, then held by its middle.
fn over_grab(v: &View, overview: Rect, dur: f64, x: f32) -> (OverGrab, Option<f64>) {
    let to_x = |t: f64| overview.left() + (t / dur.max(1e-9)) as f32 * overview.width();
    let (x0, x1) = (to_x(v.start).max(overview.left()), to_x(v.start + v.len).min(overview.right()));
    let t = ((x - overview.left()) / overview.width()) as f64 * dur;
    if (x - x0).abs() <= 10.0 && (x - x0).abs() <= (x - x1).abs() {
        (OverGrab::Left, None)
    } else if (x - x1).abs() <= 10.0 {
        (OverGrab::Right, None)
    } else if x > x0 && x < x1 {
        (OverGrab::Body(t - v.start), None)
    } else {
        let start = (t - v.len / 2.0).max(0.0);
        (OverGrab::Body(t - start), Some(start))
    }
}

pub fn time_to_x(v: &View, rect: Rect, t: f64) -> f32 {
    rect.left() + ((t - v.start) / v.len) as f32 * rect.width()
}

pub fn x_to_time(v: &View, rect: Rect, x: f32) -> f64 {
    v.start + ((x - rect.left()) / rect.width()) as f64 * v.len
}

/// Draws one channel's waveform with a centre-to-peak gradient.
#[allow(clippy::too_many_arguments)]
pub fn draw_channel(
    p: &egui::Painter,
    rect: Rect,
    data: &af2_core::Chan,
    peaks: &Peaks,
    ch: usize,
    rate: u32,
    v: &View,
    th: &Theme,
    tint: Option<[u8; 3]>,
    amp: f32,
) {
    draw_channel_gained(p, rect, data, peaks, ch, rate, v, th, tint, amp, None);
}

/// [`draw_channel`] with a level applied as it draws: `gain(x)` scales
/// the samples drawn at screen x (a clip's gain and volume line), so the
/// picture is what plays. The peaks stay as cached; only the drawing
/// scales, clipped at the lane's edges.
#[allow(clippy::too_many_arguments)]
pub fn draw_channel_gained(
    p: &egui::Painter,
    rect: Rect,
    data: &af2_core::Chan,
    peaks: &Peaks,
    ch: usize,
    rate: u32,
    v: &View,
    th: &Theme,
    tint: Option<[u8; 3]>,
    amp: f32,
    gain: Option<&dyn Fn(f32) -> f32>,
) {
    let amp = amp.clamp(MIN_AMP, crate::zoom::MAX_AMP);
    let amp_at = |x: f32| match gain {
        Some(g) => amp * g(x).max(0.0),
        None => amp,
    };
    let mid = rect.center().y;
    let half = rect.height() * WAVE_HALF;
    let w = rect.width().max(1.0) as usize;
    let spp = v.len * rate as f64 / w as f64;
    let (centre, peak) = match tint {
        Some(t) => (
            t,
            crate::theme::lerp(t, [255, 255, 255], 0.35).to_array()[..3]
                .try_into()
                .unwrap(),
        ),
        None => (th.wave_centre, th.wave_peak),
    };
    p.line_segment(
        [pos2(rect.left(), mid), pos2(rect.right(), mid)],
        Stroke::new(1.0_f32, ca(centre, 60)),
    );
    if spp <= 1.5 {
        // Zoomed in: a line through the samples, with dots when very close.
        let a = (v.start * rate as f64).floor().max(0.0) as usize;
        let b = (((v.start + v.len) * rate as f64).ceil() as usize + 1).min(data.frames());
        let pts: Vec<Pos2> = (a..b)
            .map(|i| {
                let t = i as f64 / rate as f64;
                let x = time_to_x(v, rect, t);
                let s = (data.at(i).unwrap_or(0.0) * amp_at(x)).clamp(-1.08, 1.08);
                pos2(x, mid - s * half)
            })
            .collect();
        // The glow only once samples are spread out (dense lines cost a
        // lot to draw and the glow would not show between them).
        if th.glow > 0.0 && spp <= 0.25 {
            p.add(Shape::line(
                pts.clone(),
                Stroke::new(4.0_f32, ca(centre, (40.0 * th.glow) as u8)),
            ));
        }
        p.add(Shape::line(pts.clone(), Stroke::new(1.5_f32, c(centre))));
        if spp <= 1.0 / 6.0 {
            // Samples 6+ pixels apart: sample dots in the bright waveform colour, ringed in the
            // lane background so they stand out on any theme.
            let _ = peak;
            let dot = crate::theme::lerp(centre, [255, 255, 255], 0.35);
            for q in pts {
                p.circle_filled(q, 3.4, c(th.wave_background));
                p.circle_filled(q, 2.6, dot);
            }
        }
        return;
    }
    // One strip of triangles for the whole channel: per pixel column a
    // vertex at the top, the centre line and the bottom (and, with glow,
    // a faded one just outside each edge), joined to the next column.
    // Far fewer vertices than a quad per column plus stroked outlines, so
    // dozens of tracks stay quick to zoom and scroll.
    // (Too thin to see on short lanes, where it is left out.)
    let glow = th.glow > 0.0 && half >= 12.0;
    let per = if glow { 5 } else { 3 };
    let mut mesh = Mesh::default();
    mesh.vertices.reserve(w * per + per);
    mesh.indices.reserve(w * (per - 1) * 6);
    let clear = ca(peak, 0);
    let glow_w = th.glow.clamp(0.0, 1.5);
    let centre_c = c(centre);
    let mut cols = 0u32;
    let mut push = |mesh: &mut Mesh, xf: f32, yt: f32, yb: f32, edge: Color32| {
        let i = mesh.vertices.len() as u32;
        let yt = yt.min(mid - 0.5);
        let yb = yb.max(mid + 0.5);
        if glow {
            // The edge fades out over a few pixels: the glow.
            mesh.colored_vertex(pos2(xf, yt - 1.0 - 2.0 * glow_w), clear);
        }
        mesh.colored_vertex(pos2(xf, yt), edge);
        mesh.colored_vertex(pos2(xf, mid), centre_c);
        mesh.colored_vertex(pos2(xf, yb), edge);
        if glow {
            mesh.colored_vertex(pos2(xf, yb + 1.0 + 2.0 * glow_w), clear);
        }
        if cols > 0 {
            let prev = i - per as u32;
            for k in 0..(per as u32 - 1) {
                let (a, b) = (prev + k, prev + k + 1);
                let (c2, d) = (i + k, i + k + 1);
                mesh.add_triangle(a, c2, b);
                mesh.add_triangle(b, c2, d);
            }
        }
        cols += 1;
    };
    let mut last: Option<(f32, f32, f32, Color32)> = None;
    for x in 0..w {
        let t0 = v.start + v.len * x as f64 / w as f64;
        let t1 = v.start + v.len * (x + 1) as f64 / w as f64;
        let s0 = (t0 * rate as f64).max(0.0) as usize;
        let s1 = ((t1 * rate as f64) as usize).max(s0 + 1);
        if s0 >= data.frames() {
            break;
        }
        let (lo, hi) = peaks.range(data, ch, s0, s1);
        let xf = rect.left() + x as f32;
        let a = amp_at(xf + 0.5);
        let (lo, hi) = (lo * a, hi * a);
        let yt = mid - hi.clamp(-1.0, 1.0) * half;
        let yb = mid - lo.clamp(-1.0, 1.0) * half;
        let level = hi.abs().max(lo.abs()).min(1.0);
        let edge = crate::theme::lerp(centre, peak, level.sqrt());
        push(&mut mesh, xf, yt, yb, edge);
        last = Some((xf, yt, yb, edge));
    }
    // Close the last pixel column.
    if let Some((xf, yt, yb, edge)) = last {
        push(&mut mesh, xf + 1.0, yt, yb, edge);
    }
    p.add(Shape::mesh(mesh));
}

/// One channel's band of the spectrogram picture (`cols` wide, a row per
/// entry of `row_bins`: the bin it falls in and how far to the next), from
/// the columns' levels in dB. Row by row (a row's pixels lie together in
/// the picture), the rows shared out over `threads`: the same picture
/// however it is split.
fn paint_band(
    band: &mut [Color32],
    spec: &[Vec<f32>],
    row_bins: &[(usize, f32)],
    lut: &[Color32],
    cols: usize,
    bins: usize,
    threads: usize,
) {
    if cols == 0 {
        return;
    }
    let fill = |y0: usize, rows: &mut [Color32]| {
        for (j, row) in rows.chunks_mut(cols).enumerate() {
            let (b, fr) = row_bins[y0 + j];
            let b1 = (b + 1).min(bins - 1);
            for (px, col) in row.iter_mut().zip(spec) {
                let db = col[b] + (col[b1] - col[b]) * fr;
                let level = ((db + 110.0) / 100.0).clamp(0.0, 1.0);
                *px = lut[(level * 255.0).round() as usize];
            }
        }
    };
    let rows = row_bins.len();
    if threads <= 1 || cols * rows < 1 << 16 {
        fill(0, band);
    } else {
        let per = rows.div_ceil(threads);
        std::thread::scope(|s| {
            for (i, chunk) in band.chunks_mut(per * cols).enumerate() {
                let fill = &fill;
                s.spawn(move || fill(i * per, chunk));
            }
        });
    }
}

/// The frequency scale's marks for a band `px` tall: `SpecView::ticks`,
/// kept while the view, rate and height stay the same (working them out
/// tries thousands of candidate steps, every frame, for every band).
fn freq_ticks(spec: &crate::zoom::SpecView, ny: f64, px: f32) -> Vec<(f64, String)> {
    type Key = (crate::zoom::SpecView, f64, f32);
    thread_local! {
        static LAST: std::cell::RefCell<Option<(Key, Vec<(f64, String)>)>> =
            const { std::cell::RefCell::new(None) };
    }
    let key = (*spec, ny, px);
    LAST.with(|l| {
        let mut l = l.borrow_mut();
        match &*l {
            Some((k, v)) if *k == key => v.clone(),
            _ => {
                let v = spec.ticks(ny, px, 16.0);
                *l = Some((key, v.clone()));
                v
            }
        }
    })
}

fn spectrogram_texture(
    ui: &egui::Ui,
    st: &State,
    caches: &mut Caches,
    cols: usize,
    rows_per_ch: usize,
) -> Option<egui::TextureHandle> {
    let d = st.doc()?;
    // The document is part of the key: another file at the same version
    // and view must not show the drawing of one just closed.
    let key = (
        d.id,
        d.version,
        (d.view.start * 1000.0) as i64,
        (d.view.len * 100_000.0) as i64,
        cols,
        rows_per_ch,
        st.theme.name.clone()
            + &format!("{:?}{:?}{:?}", st.theme.spectrum, st.spec, st.spec_colors),
    );
    if let Some((tex, k)) = &caches.spectro {
        if *k == key {
            return Some(tex.clone());
        }
    }
    let rate = d.buf.rate as f64;
    let start = (d.view.start * rate) as usize;
    let end = ((d.view.start + d.view.len) * rate) as usize;
    let nch = d.buf.num_channels().min(SPEC_MAX_CH);
    let size = st.spec.fft;
    let ny = rate / 2.0;
    let bins = size / 2;
    // Each row's place between bins, top row the highest frequency, on
    // the view's range and scale.
    let row_bins: Vec<(usize, f32)> = (0..rows_per_ch)
        .map(|y| {
            let pos = 1.0 - (y as f64 + 0.5) / rows_per_ch as f64;
            let f = st.spec.freq_at(pos, ny);
            let b = (f / ny * bins as f64).clamp(0.0, (bins - 1) as f64);
            (b.floor() as usize, b.fract() as f32)
        })
        .collect();
    if cols == 0 {
        return None;
    }
    let lut: Vec<Color32> = crate::spectral_select::color_lut(st)
        .iter()
        .map(|&[r, g, b]| Color32::from_rgb(r, g, b))
        .collect();
    let mut img = egui::ColorImage::new([cols, rows_per_ch * nch], Color32::BLACK);
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, 8);
    for ch in 0..nch {
        let spec = af2_dsp::fft::spectrogram(&d.buf.channels[ch], start, end, cols, size);
        let band = &mut img.pixels[ch * rows_per_ch * cols..(ch + 1) * rows_per_ch * cols];
        paint_band(band, &spec, &row_bins, &lut, cols, bins, threads);
    }
    // The colour under the frequency scale, row by row (the picture's
    // right-hand columns the scale covers).
    // (The picture has a column per two pixels.)
    let edge_cols = ((SCALE_W / 2.0) as usize).clamp(1, cols);
    caches.spectro_edge = img
        .pixels
        .chunks(cols)
        .map(|row| {
            let tail = &row[cols - edge_cols..];
            let n = tail.len() as u32;
            let sum = tail.iter().fold([0u32; 3], |a, p| [a[0] + p.r() as u32, a[1] + p.g() as u32, a[2] + p.b() as u32]);
            [(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8]
        })
        .collect();
    // Drawn into the same texture again rather than a new one: a texture
    // made and freed between two paints (as before the window is first
    // shown) would be written to after it is gone.
    let tex = match caches.spectro.take() {
        Some((mut tex, _)) => {
            tex.set(img, egui::TextureOptions::LINEAR);
            tex
        }
        None => ui
            .ctx()
            .load_texture("spectrogram", img, egui::TextureOptions::LINEAR),
    };
    caches.spectro = Some((tex.clone(), key));
    Some(tex)
}

pub fn editor(ui: &mut egui::Ui, st: &mut State, caches: &mut Caches) {
    let th = st.theme.clone();
    if st.doc().is_none() {
        let area = ui.available_rect_before_wrap();
        empty_state(
            ui,
            &th,
            "Open or drop an audio file to start",
            "Ctrl+O to open • WAV, FLAC, MP3, OGG, M4A, AIFF, MOGG, DTS WAV and more",
        );
        crate::skin::editor_art(&ui.painter_at(area), area, &th, true);
        return;
    }
    // (No file tabs: the Files panel lists the open files and picks one.)
    let full = ui.available_rect_before_wrap();
    let (rect, resp) = ui.allocate_exact_size(full.size(), Sense::click_and_drag());
    let p = ui.painter_at(rect);
    let overview = Rect::from_min_size(rect.min, vec2(rect.width(), 22.0));
    let ruler = Rect::from_min_size(
        pos2(rect.left(), overview.bottom() + 2.0),
        vec2(rect.width(), 20.0),
    );
    let body = Rect::from_min_max(pos2(rect.left(), ruler.bottom()), rect.max);
    let spectral = st.doc().is_some_and(|d| d.spectral);
    let (wave_area, spec_area) = if spectral {
        let split = body.top() + body.height() * st.spec_split.clamp(0.1, 0.9);
        (
            Rect::from_min_max(body.min, pos2(body.right(), split - 2.0)),
            Some(Rect::from_min_max(pos2(body.left(), split + 2.0), body.max)),
        )
    } else {
        (body, None)
    };

    // The ruler is its own widget on top: it moves the playhead.
    let rresp = ui.interact(
        ruler,
        ui.id().with("af2-wave-ruler"),
        Sense::click_and_drag(),
    );
    // The spectral tools take the spectrum's pointer while chosen; the
    // divider sits between waveform and spectrum.
    let spec_resp = spec_area.and_then(|sa| crate::spectral_select::overlay(ui, st, sa));
    if spec_area.is_some() {
        crate::spectral_select::divider(ui, st, body, (wave_area.bottom() + 2.0).round());
    }
    // The Volume Curve's line, while its window is open.
    crate::gain_envelope_ui::input(ui, st, wave_area);
    // The channel names switch channels on and off (on top of the rest).
    let switches = channel_switches(ui, st, wave_area, spec_area);

    // The level HUD floats over the editor view (waveform and spectrum
    // both when the spectral display is on); it takes the wheel over it
    // before the editor zooms with it.
    let hud_area = spec_area.map_or(wave_area, |sa| wave_area.union(sa));
    crate::level_hud::show(ui.ctx(), st, hud_area, &th);

    // Interaction first so drawing shows this frame's state.
    st.wave_px = body.width();
    // Over any of the editor's own widgets (the frequency scale's drag
    // area, the channel switches) counts too: only something on a layer
    // above, such as a menu, takes the pointer away.
    let hover = resp
        .hover_pos()
        .or(rresp.hover_pos())
        .or_else(|| spec_resp.as_ref().and_then(|r| r.hover_pos()))
        .or_else(|| {
            ui.input(|i| i.pointer.hover_pos())
                .filter(|_| ui.rect_contains_pointer(rect))
        });
    if let Some(hp) = hover {
        let input = ui.input(|i| {
            crate::zoom::WheelInput::read(
                i.raw_scroll_delta.into(),
                i.zoom_delta(),
                i.modifiers.command || i.modifiers.ctrl,
                i.modifiers.shift,
                i.modifiers.alt,
            )
        });
        if let Some(input) = input {
            let areas = Areas {
                overview,
                ruler,
                body,
                wave: wave_area,
                spec: spec_area,
            };
            wheel(st, &areas, hp, input);
        }
    }
    // Dragging the frequency scale slides through the frequencies.
    if let Some(sa) = spec_area {
        freq_scale_drag(ui, st, sa);
    }
    let mut moved_by_hand = false;
    let playing = st.transport_playing();
    let snap_marks: Vec<f64> = st
        .doc()
        .map(|d| d.markers.iter().map(|m| m.time).collect())
        .unwrap_or_default();
    let ghost = {
        let (v, dur) = st
            .doc()
            .map_or((View::fit(1.0), 0.0), |d| (d.view, d.duration()));
        crate::ruler::input(ui, st, &rresp, body, &v, dur, &snap_marks, false)
    };
    // Middle-button drag anywhere pans in time.
    if let Some(dv) = crate::ruler::pan_delta(ui, &resp).or(crate::ruler::pan_delta(ui, &rresp)) {
        let lim = st.doc_limits();
        let d = st.doc_mut().unwrap();
        d.view.pan_px(-dv.x as f64, body.width() as f64, &lim);
        moved_by_hand = true;
    }
    let snap_view = st.doc().map(|d| d.view).unwrap_or(View::fit(1.0));
    let snapped = |st: &State, t: f64| crate::ruler::snap(st, t, &snap_view, body, &snap_marks);
    let drag_t = resp
        .interact_pointer_pos()
        .map(|pp| snapped(st, x_to_time(&snap_view, body, pp.x)));
    // Where the button went down while it is held: a drag only counts as
    // started a few pixels later, by when the pointer may have left the
    // edge it grabbed.
    let on_edge = held_at(ui)
        .or(resp.interact_pointer_pos())
        .or(resp.hover_pos())
        .filter(|pp| body.contains(*pp))
        .and_then(|pp| crate::ruler::edge_at(st.doc().and_then(|d| d.sel), &snap_view, body, pp.x));
    if on_edge.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    if let (Some(hp), Some(d)) = (resp.hover_pos().filter(|p| overview.contains(*p)), st.doc()) {
        let icon = match caches.wave_drag {
            Some(WaveDrag::Overview(OverGrab::Left | OverGrab::Right)) => egui::CursorIcon::ResizeHorizontal,
            Some(WaveDrag::Overview(_)) => egui::CursorIcon::Grabbing,
            _ => match over_grab(&d.view, overview, d.duration(), hp.x).0 {
                OverGrab::Left | OverGrab::Right => egui::CursorIcon::ResizeHorizontal,
                OverGrab::Body(_) => egui::CursorIcon::Grab,
            },
        };
        ui.ctx().set_cursor_icon(icon);
    }
    {
        let d = st.doc_mut().unwrap();
        let dur = d.duration();
        if resp.drag_started_by(egui::PointerButton::Primary) {
            // Where the press began (the drag is noticed a few pixels on).
            let origin = ui.input(|i| i.pointer.press_origin());
            if let Some(pp) = origin.or_else(|| resp.interact_pointer_pos()) {
                if overview.contains(pp) {
                    let (g, jump) = over_grab(&d.view, overview, dur, pp.x);
                    if let Some(start) = jump {
                        d.view.start = start;
                        moved_by_hand = true;
                    }
                    caches.wave_drag = Some(WaveDrag::Overview(g));
                } else {
                    let t = drag_t.unwrap_or(0.0).clamp(0.0, dur);
                    // Grab the far edge when starting on an existing edge.
                    let anchor = on_edge.map_or(t, |(_, other)| other);
                    caches.wave_drag = Some(WaveDrag::Select { anchor });
                }
            }
        }
        if let (Some(drag), Some(pp)) = (caches.wave_drag, resp.interact_pointer_pos()) {
            if resp.dragged_by(egui::PointerButton::Primary) {
                match drag {
                    WaveDrag::Overview(g) => {
                        moved_by_hand = true;
                        let t = (((pp.x - overview.left()) / overview.width()) as f64 * dur).clamp(0.0, dur);
                        let end = d.view.start + d.view.len;
                        let min = (dur / 1e6).max(1e-4);
                        match g {
                            OverGrab::Body(off) => d.view.start = (t - off).max(0.0),
                            OverGrab::Left => {
                                let s0 = t.min(end - min).max(0.0);
                                d.view.len = end - s0;
                                d.view.start = s0;
                            }
                            OverGrab::Right => d.view.len = (t - d.view.start).max(min),
                        }
                    }
                    WaveDrag::Select { anchor } => {
                        let t = drag_t.unwrap_or(0.0).clamp(0.0, dur);
                        d.sel = Some((anchor.min(t), anchor.max(t)));
                        d.cursor = anchor.min(t);
                        // Scroll while dragging past an edge.
                        if pp.x > body.right() - 4.0 {
                            d.view.start += d.view.len * 0.02;
                        } else if pp.x < body.left() + 4.0 {
                            d.view.start = (d.view.start - d.view.len * 0.02).max(0.0);
                        }
                    }
                }
            }
        }
        if resp.drag_stopped() {
            caches.wave_drag = None;
        }
        if resp.clicked() {
            if let Some(pp) = resp.interact_pointer_pos() {
                if overview.contains(pp) {
                    let t = ((pp.x - overview.left()) / overview.width()) as f64 * dur;
                    d.view.start = (t - d.view.len / 2.0).max(0.0);
                    moved_by_hand = true;
                } else if on_edge.is_none() {
                    // A click on a selection edge keeps the selection.
                    // While playing, only the ruler moves the playhead.
                    if !playing {
                        d.cursor = x_to_time(&d.view, body, pp.x).clamp(0.0, dur);
                    }
                    d.sel = None;
                }
            }
        }
        if resp.double_clicked() {
            // What is in view (Select All takes the whole file).
            let a = d.view.start.clamp(0.0, dur);
            let b = (d.view.start + d.view.len).clamp(a, dur);
            d.sel = Some((a, b));
        }
    }
    if moved_by_hand {
        st.hand_moved_view();
    }
    // A time selection or a click outside the spectral tools ends the
    // spectral selection.
    let on_overview = resp
        .interact_pointer_pos()
        .is_some_and(|pp| overview.contains(pp));
    if (resp.drag_started() || resp.clicked()) && !on_overview {
        if let Some(d) = st.doc_mut() {
            d.spec_sel.clear();
        }
    }
    // Right-click on the spectrum: its view menu.
    if let Some(sa) = spec_area {
        spectrum_menu(ui, st, spec_resp.as_ref().unwrap_or(&resp), sa);
    }

    let pos = st.position();
    // Recording into this file: where the take has reached.
    let rec_end = match st.recording_target {
        Some(crate::state::RecordTarget::File(doc, at)) if st.current == Some(doc) => st
            .engine
            .as_ref()
            .filter(|e| e.is_recording())
            .map(|e| at + e.recording_len_secs()),
        _ => None,
    };
    {
        // Whatever moved the view this frame, it stays inside the file (and
        // the take growing past its end, while recording).
        let d = st.doc_mut().unwrap();
        let dur = d.duration();
        match rec_end {
            Some(end) => {
                follow_take(&mut d.view, end);
                d.view.clamp_to(dur.max(end * 1.25));
            }
            None => d.view.clamp_to(dur),
        }
    }
    let d = st.doc().unwrap();
    let v = d.view;
    let dur = d.duration();
    let nch = d.buf.num_channels().max(1);

    // Overview: whole file in miniature, with the visible window.
    p.rect_filled(overview, Rounding::same(th.rounding), c(th.wave_background));
    let ov = View {
        start: 0.0,
        len: dur.max(1e-6),
    };
    draw_channel(
        &p,
        overview.shrink(2.0),
        &d.buf.channels[0],
        &d.peaks,
        0,
        d.buf.rate,
        &ov,
        &th,
        None,
        1.0,
    );
    let vx0 = time_to_x(&ov, overview, v.start);
    let vx1 = time_to_x(&ov, overview, v.start + v.len);
    let win = Rect::from_min_max(
        pos2(vx0.max(overview.left()), overview.top()),
        pos2(vx1.min(overview.right()), overview.bottom()),
    );
    p.rect_filled(win, Rounding::same(3.0), ca(th.accent, 30));
    p.rect_stroke(win, Rounding::same(3.0), Stroke::new(1.0_f32, c(th.accent)));
    // Grips on the window's ends: drag one to zoom.
    for x in [win.left() + 2.5, win.right() - 2.5] {
        p.rect_filled(
            Rect::from_center_size(pos2(x, win.center().y), vec2(3.0, (win.height() - 8.0).max(4.0))),
            Rounding::same(1.5),
            c(th.accent),
        );
    }

    let tc = st.time_ctx();
    crate::ruler::draw_ruler(&p, ruler, &v, &th, &d.markers, &tc);

    // Waveform lanes, the theme's art behind them.
    p.rect_filled(wave_area, Rounding::ZERO, c(th.wave_background));
    crate::skin::editor_art(&p, rect, &th, false);
    let step = tc.ruler_step(v.len, wave_area.width());
    let first = (v.start / step).floor() as i64;
    for i in first..=((v.start + v.len) / step).ceil() as i64 {
        let x = time_to_x(&v, wave_area, i as f64 * step);
        p.line_segment(
            [pos2(x, body.top()), pos2(x, body.bottom())],
            Stroke::new(1.0_f32, c(th.grid)),
        );
    }
    let lane_h = wave_area.height() / nch as f32;
    // The dB scale's words sit straight on the lane, nothing drawn
    // behind them (plates and outlines both hid the waveform). Each takes
    // the colour that reads on what is under it: the lane's ground, or the
    // waveform where the sound reaches its level (picked once a frame).
    let db_on_wave = c(crate::theme::readable(
        &[th.wave_peak, th.wave_centre],
        &[th.wave_background, th.text, th.text_dim, th.panel],
        crate::theme::READ_TEXT,
    ));
    let db_col = c(crate::theme::readable(
        &[th.wave_background],
        &[
            crate::theme::over(th.wave_background, ca(th.text_dim, 170)),
            th.text_dim,
            th.text,
            th.panel,
        ],
        crate::theme::READ_TEXT,
    ));
    // The HUD's level waiting to apply, drawn over what it changes (the
    // selection or the whole file, the channels switched on).
    // (Not with a spectral selection: only some of the sound changes
    // there, so scaling the whole waveform would mislead.)
    let hud_gain = st.level_hud.pending_gain().filter(|_| d.spectral_area().is_none());
    let hud_span = match d.sel.filter(|s| (s.1 - s.0).abs() > 1e-6) {
        Some((a, b)) => (time_to_x(&v, wave_area, a), time_to_x(&v, wave_area, b)),
        None => (f32::NEG_INFINITY, f32::INFINITY),
    };
    // And the Volume Curve's line, as it is being shaped.
    let line = crate::gain_envelope_ui::active(st);
    let hud_fn = |x: f32| {
        let hud = match hud_gain {
            Some(g) if x >= hud_span.0 && x <= hud_span.1 => g,
            _ => 1.0,
        };
        let shaped = line.as_ref().map_or(1.0, |(env, span)| {
            crate::gain_envelope_ui::gain_at(env, *span, x_to_time(&v, wave_area, x))
        });
        hud * shaped
    };
    let gains = hud_gain.is_some() || line.is_some();
    for ch in 0..nch {
        let gained: Option<&dyn Fn(f32) -> f32> =
            (gains && d.chans.is_on(ch)).then_some(&hud_fn as &dyn Fn(f32) -> f32);
        let lane = Rect::from_min_size(
            pos2(wave_area.left(), wave_area.top() + lane_h * ch as f32),
            vec2(wave_area.width(), lane_h),
        );
        if ch > 0 {
            p.line_segment(
                [lane.left_top(), lane.right_top()],
                Stroke::new(1.0_f32, c(th.border)),
            );
        }
        draw_channel_gained(
            &p,
            lane,
            &d.buf.channels[ch],
            &d.peaks,
            ch,
            d.buf.rate,
            &v,
            &th,
            None,
            d.amp,
            gained,
        );
        // A theme that shows selections inverted: the selected part of the
        // lane drawn again with its colours turned over.
        if let Some((a, b)) = d.sel.filter(|_| th.invert_selection) {
            let x0 = time_to_x(&v, lane, a).max(lane.left());
            let x1 = time_to_x(&v, lane, b).min(lane.right());
            if x1 > x0 {
                let r = Rect::from_min_max(pos2(x0, lane.top()), pos2(x1, lane.bottom()));
                let turn = |c: crate::theme::Rgb| c.map(|x| 255 - x);
                let ip = p.with_clip_rect(r.intersect(p.clip_rect()));
                ip.rect_filled(r, Rounding::ZERO, c(turn(th.wave_background)));
                draw_channel_gained(
                    &ip,
                    lane,
                    &d.buf.channels[ch],
                    &d.peaks,
                    ch,
                    d.buf.rate,
                    &v,
                    &th,
                    Some(turn(th.wave_centre)),
                    d.amp,
                    gained,
                );
            }
        }
        // dB scale at the right edge, following the amplitude zoom:
        // zoomed in, the quieter marks get room and show.
        let mut last_label = f32::NEG_INFINITY;
        let mut last_tick = f32::NEG_INFINITY;
        let half = lane.height() * WAVE_HALF;
        // How far the waveform reaches under the labels (y, top and
        // bottom), so a label over it can take the waveform's colour.
        let under = {
            let rate = d.buf.rate as f64;
            let s = |x: f32| (x_to_time(&v, lane, x).max(0.0) * rate) as usize;
            let (lo, hi) = d.peaks.range(&d.buf.channels[ch], ch, s(lane.right() - 30.0), s(lane.right() - 6.0) + 1);
            let k = d.amp * half;
            (lane.center().y - hi.max(0.0) * k, lane.center().y - lo.min(0.0) * k)
        };
        if d.amp < 0.999 {
            // Zoomed out past 0 dB: full scale marked across the lane, the
            // headroom above it.
            let g = d.amp.clamp(MIN_AMP, 1.0) * half;
            for y in [lane.center().y - g, lane.center().y + g] {
                p.line_segment(
                    [pos2(lane.left(), y), pos2(lane.right() - DB_RULER_W, y)],
                    Stroke::new(1.0_f32, ca(th.text_dim, 60)),
                );
            }
        }
        for (db, g) in level_marks(d.amp, half) {
            if g > half + 0.5 {
                continue;
            }
            // Quiet marks crowd the centre line: only those with room.
            if (g - last_tick).abs() < 4.0 {
                continue;
            }
            last_tick = g;
            for y in [lane.center().y - g, lane.center().y + g] {
                p.line_segment(
                    [pos2(lane.right() - 6.0, y), pos2(lane.right(), y)],
                    Stroke::new(1.0_f32, c(th.border)),
                );
            }
            // Labels above the centre line, at least 11 px apart.
            let y = lane.center().y - g;
            // The mark on the lane's top edge (0 dB at 1x) is labelled
            // just under the edge, so it reads as the edge's level.
            let at_top = y < lane.top() + 5.0;
            if (y - last_label).abs() >= 11.0 && (!at_top || y > lane.top() - 0.5) {
                let at = pos2(lane.right() - 8.0, if at_top { lane.top() + 1.0 } else { y });
                let align = if at_top { Align2::RIGHT_TOP } else { Align2::RIGHT_CENTER };
                let words = if db == 0.0 {
                    "0".to_string()
                } else if db > 0.0 {
                    format!("+{db:.0}")
                } else {
                    format!("{db:.0}")
                };
                // Over the waveform when most of the word's height is.
                let mid = if at_top { at.y + 4.5 } else { at.y };
                let on_wave = mid >= under.0 && mid <= under.1;
                p.text(at, align, words, FontId::proportional(8.5), if on_wave { db_on_wave } else { db_col });
                last_label = y;
            }
        }
    }

    // Spectral display.
    if let Some(sa) = spec_area {
        let cols = ((sa.width() / 2.0) as usize).clamp(32, 1024);
        let rows = ((sa.height() / nch.min(SPEC_MAX_CH) as f32) as usize).clamp(64, 512);
        if let Some(tex) = spectrogram_texture(ui, st, caches, cols, rows) {
            p.image(
                tex.id(),
                sa,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        let live_edge = live_spectrum(&p, st, caches, sa, &v);
        let d = st.doc().unwrap();
        let lane_h = sa.height() / nch.min(SPEC_MAX_CH) as f32;
        let ny = d.buf.rate as f64 / 2.0;
        // The frequency scale, as Audiform 1 draws it: a short mark and the
        // label beside it, and a heading at the top of each band. Nothing is
        // drawn behind it: the words sit on the spectrogram, each in the
        // colour that reads on what is under it there.
        let edge = live_edge.as_ref().unwrap_or(&caches.spectro_edge);
        let ground_at = |y: f32| -> Vec<crate::theme::Rgb> {
            if edge.is_empty() {
                return vec![th.wave_background];
            }
            let row = |y: f32| (((y - sa.top()) / sa.height().max(1.0)) * edge.len() as f32).clamp(0.0, edge.len() as f32 - 1.0) as usize;
            let (a, b) = (row(y - 6.0), row(y + 6.0));
            edge[a.min(b)..=a.max(b)].to_vec()
        };
        let word_col = |y: f32, picks: &[crate::theme::Rgb]| {
            let mut all = picks.to_vec();
            all.extend([[255, 255, 255], [0, 0, 0]]);
            c(crate::theme::readable(&ground_at(y), &all, crate::theme::READ_TEXT))
        };
        let bands = nch.min(SPEC_MAX_CH);
        for ch in 0..bands {
            let lane = Rect::from_min_size(
                pos2(sa.left(), sa.top() + lane_h * ch as f32),
                vec2(sa.width(), lane_h),
            );
            // Flush to the right edge, as the dB scale above is: marks on
            // the edge, words right-aligned just inside them.
            let x = sa.right();
            // (Each band's channel name is its on/off switch, beside this.)
            let heading = if st.spec.notes {
                "Note".to_string()
            } else {
                "Hz".to_string()
            };
            p.text(
                pos2(x - 8.0, lane.top() + 2.0),
                Align2::RIGHT_TOP,
                heading,
                FontId::proportional(10.0),
                word_col(lane.top() + 8.0, &[th.accent, th.text]),
            );
            let labels = lane.height() >= 40.0;
            for (f, label) in freq_ticks(&st.spec, ny, lane.height()) {
                let y = lane.bottom() - st.spec.pos(f, ny) as f32 * lane.height();
                let from_top = y - lane.top();
                // Clear of the heading at the top and of the band's foot.
                if from_top < 18.0 || from_top > lane.height() - 6.0 {
                    continue;
                }
                let col = word_col(y, &[th.text_dim, th.text]);
                p.line_segment([pos2(x - 6.0, y), pos2(x, y)], Stroke::new(1.0_f32, col));
                if labels {
                    p.text(pos2(x - 8.0, y), Align2::RIGHT_CENTER, label, FontId::proportional(10.0), col);
                }
            }
            if ch > 0 {
                p.line_segment(
                    [lane.left_top(), lane.right_top()],
                    Stroke::new(1.0_f32, c(th.background)),
                );
            }
        }
        crate::spectral_select::draw(ui, st, sa, &p);
    }

    let d = st.doc().unwrap();
    // Selection wash.
    if let Some((a, b)) = d.sel {
        let x0 = time_to_x(&v, body, a).max(body.left());
        let x1 = time_to_x(&v, body, b).min(body.right());
        if x1 > x0 {
            let r = Rect::from_min_max(pos2(x0, body.top()), pos2(x1, body.bottom()));
            // Inverted in the waveform lanes (above); washed elsewhere.
            let wash = match (th.invert_selection, spec_area) {
                (false, _) => Some(r),
                (true, Some(sa)) => Some(r.intersect(sa)),
                (true, None) => None,
            };
            if let Some(w) = wash.filter(|w| w.is_positive()) {
                p.rect_filled(w, Rounding::ZERO, ca(th.selection, th.selection_alpha));
            }
            for x in [x0, x1] {
                p.line_segment(
                    [pos2(x, body.top()), pos2(x, body.bottom())],
                    Stroke::new(1.0_f32, ca(th.selection, 160)),
                );
            }
        }
    }
    // Channels switched off: dimmed, over the selection too.
    draw_channel_switches(&p, d, &th, wave_area, spec_area, &switches);
    // Markers.
    for m in &d.markers {
        let x = time_to_x(&v, body, m.time);
        if x >= body.left() && x <= body.right() {
            dashed_v(&p, x, body.top(), body.bottom(), c(th.marker));
            p.text(
                pos2(x + 3.0, body.top() + 2.0),
                Align2::LEFT_TOP,
                &m.name,
                FontId::proportional(10.0),
                c(th.marker),
            );
        }
    }
    // Start marker, the ruler drag's target, the playhead.
    if let Some(s) = st.start_marker {
        let x = time_to_x(&v, body, s);
        if x >= body.left() && x <= body.right() {
            crate::ruler::start_marker(&p, x, ruler, body.bottom(), &th);
        }
    }
    if let Some(g) = ghost {
        crate::ruler::ghost(&p, time_to_x(&v, body, g), ruler.top(), body.bottom(), &th);
    }
    live_take(&p, st, wave_area, &v);
    crate::gain_envelope_ui::draw(ui, &p, st, wave_area);
    let x = time_to_x(&v, body, pos);
    if x >= body.left() && x <= body.right() {
        playhead(&p, x, ruler.top(), body.bottom(), &th);
    }
    if let Some(hp) = hover {
        if body.contains(hp) {
            // The time under the mouse in the ruler's format and, over the
            // spectrum, the frequency under it (each can be turned off in
            // Preferences).
            let mut lines = Vec::new();
            if st.prefs.hover_time {
                lines.push(tc.format(x_to_time(&v, body, hp.x)));
            }
            if st.prefs.hover_freq {
                if let Some(hz) = spec_area.and_then(|sa| crate::spectral_select::hz_at(st, sa, hp))
                {
                    lines.push(crate::zoom::hz_readout(hz));
                }
            }
            if !lines.is_empty() {
                p.text(
                    hp + vec2(10.0, -14.0),
                    Align2::LEFT_BOTTOM,
                    lines.join("\n"),
                    FontId::monospace(10.0),
                    ca(th.text, 200),
                );
            }
        }
    }
    if let Some(sa) = spec_area {
        crate::spectral_select::action_bar(ui, st, sa);
    }
}

/// Width of the spectrum's frequency scale at its right edge.
const SCALE_W: f32 = 46.0;

/// Most channels the spectral display shows a band for (7.1.4 is 12).
pub const SPEC_MAX_CH: usize = 16;

/// One channel name's place on screen: its switch.
struct Switch {
    ch: usize,
    rect: Rect,
    hovered: bool,
}

const SWITCH_FONT: f32 = 10.5;

/// Where each channel's name sits: in the waveform lanes left of the
/// level scale, and in the spectrum bands left of the frequency scale.
fn switch_rects(
    ui: &egui::Ui,
    nch: usize,
    mask: Option<u32>,
    wave: Rect,
    spec: Option<Rect>,
) -> Vec<(usize, Rect)> {
    let size = |name: &str| {
        ui.fonts(|f| {
            f.layout_no_wrap(
                name.to_string(),
                FontId::proportional(SWITCH_FONT),
                Color32::WHITE,
            )
            .size()
        })
    };
    let place = |ch: usize, right: f32, top: f32| {
        let s = size(channel_name_in(nch, mask, ch));
        Rect::from_min_max(pos2(right - s.x, top), pos2(right, top + s.y)).expand2(vec2(4.0, 1.5))
    };
    let lane_h = wave.height() / nch as f32;
    let mut out: Vec<(usize, Rect)> = (0..nch)
        .map(|ch| {
            (
                ch,
                place(
                    ch,
                    wave.right() - 30.0,
                    wave.top() + lane_h * ch as f32 + 3.0,
                ),
            )
        })
        .collect();
    if let Some(sa) = spec {
        let bands = nch.min(SPEC_MAX_CH);
        let band_h = sa.height() / bands as f32;
        out.extend((0..bands).map(|ch| {
            (
                ch,
                place(
                    ch,
                    sa.right() - 30.0,
                    sa.top() + band_h * ch as f32 + 3.0,
                ),
            )
        }));
    }
    out
}

/// A click on channel `ch`'s name: Alt+click (as in Audition) or Ctrl
/// (Cmd)+click keeps it alone, or brings every channel back when it
/// already is; a plain click switches it off or on.
pub fn switch_click(
    set: crate::wave_channels::ChannelSet,
    ch: usize,
    m: egui::Modifiers,
) -> crate::wave_channels::ChannelSet {
    if m.command || m.ctrl || m.alt {
        set.solo(ch)
    } else {
        set.toggle(ch)
    }
}

/// The channel names as switches: a click switches that channel off or
/// on; a double-click, Alt+click or Ctrl+click keeps it alone (or brings
/// every channel back).
fn channel_switches(ui: &egui::Ui, st: &mut State, wave: Rect, spec: Option<Rect>) -> Vec<Switch> {
    let Some(d) = st.doc() else {
        return Vec::new();
    };
    let nch = d.buf.num_channels().max(1);
    let mask = d.speaker_mask();
    let set = d.chans;
    let mut out = Vec::new();
    let mut new_set = None;
    let mut assign: Option<(usize, u32)> = None;
    let bits = crate::speakers::assignable(nch).then(|| crate::speakers::bits_of(d));
    for (i, (ch, rect)) in switch_rects(ui, nch, mask, wave, spec)
        .into_iter()
        .enumerate()
    {
        let r = ui.interact(
            rect,
            ui.id().with(("af2-chan-switch", i)),
            Sense::click_and_drag(),
        );
        let name = channel_long_name_in(nch, mask, ch);
        let r = if nch == 1 {
            r.on_hover_text(tr("Mono: the only channel, always on"))
        } else if set.is_on(ch) {
            r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr!(
                "{0}: click to switch this channel off. Double-click to solo it, and again to bring every channel back. Right-click to choose its speaker.",
                name
            ))
        } else {
            r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr!(
                "{0} is off: click to switch it back on. Double-click to solo it. Right-click to choose its speaker.",
                name
            ))
        };
        if r.clicked() && nch > 1 {
            // A double-click's first click has switched the channel already:
            // it solos from how things were before that one. (A third quick
            // click does nothing more.)
            let was = ui.id().with("af2-chan-before");
            if r.double_clicked() {
                let before = ui.data(|m| m.get_temp::<(usize, crate::wave_channels::ChannelSet)>(was));
                new_set = Some(before.filter(|b| b.0 == ch).map_or(set, |b| b.1).solo(ch));
            } else if !r.triple_clicked() {
                ui.data_mut(|m| m.insert_temp(was, (ch, set)));
                new_set = Some(switch_click(set, ch, ui.input(|i| i.modifiers)));
            }
        }
        // Right-click: the speaker this channel is for, as in Audition.
        if let Some(bits) = &bits {
            let cur = bits.get(ch).copied();
            r.context_menu(|ui| {
                ui.label(egui::RichText::new(format!("Channel {}", ch + 1)).strong());
                ui.separator();
                for (bit, label) in crate::speakers::SPEAKERS {
                    if ui.selectable_label(cur == Some(bit), label).clicked() {
                        assign = Some((ch, bit));
                        ui.close_menu();
                    }
                }
            });
        }
        out.push(Switch {
            ch,
            rect,
            hovered: r.hovered(),
        });
    }
    if let (Some(n), Some(d)) = (new_set, st.doc_mut()) {
        d.chans = n;
    }
    if let (Some((ch, bit)), Some(d)) = (assign, st.doc_mut()) {
        d.assign_speaker(ch, bit);
    }
    out
}

/// Dims the lanes of channels switched off and draws every channel's
/// name: struck through and faint when off.
fn draw_channel_switches(
    p: &egui::Painter,
    d: &crate::state::Doc,
    th: &Theme,
    wave: Rect,
    spec: Option<Rect>,
    switches: &[Switch],
) {
    let nch = d.buf.num_channels().max(1);
    let set = d.chans;
    let lane_h = wave.height() / nch as f32;
    for ch in (0..nch).filter(|&k| !set.is_on(k)) {
        let lane = Rect::from_min_size(
            pos2(wave.left(), wave.top() + lane_h * ch as f32),
            vec2(wave.width(), lane_h),
        );
        p.rect_filled(lane, Rounding::ZERO, ca(th.wave_background, 200));
        if let Some(sa) = spec {
            let bands = nch.min(SPEC_MAX_CH);
            if ch < bands {
                let band_h = sa.height() / bands as f32;
                let band = Rect::from_min_size(
                    pos2(sa.left(), sa.top() + band_h * ch as f32),
                    vec2(sa.width() - SCALE_W, band_h),
                );
                p.rect_filled(band, Rounding::ZERO, Color32::from_black_alpha(175));
            }
        }
    }
    // The names sit on a plate of the lanes' ground (firmer when hovered),
    // so they read over the waveform and the spectrogram alike; their
    // colours are the theme's first that read on it.
    let ground = [th.wave_background];
    let bright = c(crate::theme::readable(
        &ground,
        &[th.text, th.panel],
        crate::theme::READ_TEXT,
    ));
    let dim = crate::theme::readable(
        &ground,
        &[th.text_dim, th.text, th.panel],
        crate::theme::READ_TEXT,
    );
    for s in switches {
        let on = set.is_on(s.ch);
        let hot = s.hovered && nch > 1;
        p.rect_filled(
            s.rect,
            Rounding::same(3.0),
            ca(th.wave_background, if hot { 235 } else { 200 }),
        );
        if hot {
            p.rect_stroke(
                s.rect,
                Rounding::same(3.0),
                Stroke::new(1.0_f32, ca(th.accent, 160)),
            );
        }
        let col = match (on, set.some_off()) {
            (true, true) => bright,
            (true, false) => c(dim),
            (false, _) => ca(dim, 110),
        };
        p.text(
            s.rect.center(),
            Align2::CENTER_CENTER,
            channel_name_in(nch, d.speaker_mask(), s.ch),
            FontId::proportional(SWITCH_FONT),
            col,
        );
        if !on {
            let y = s.rect.center().y;
            p.line_segment(
                [pos2(s.rect.left() + 2.0, y), pos2(s.rect.right() - 2.0, y)],
                Stroke::new(1.2_f32, ca(dim, 170)),
            );
        }
    }
}

/// The Waveform editor's parts, for the wheel.
struct Areas {
    overview: Rect,
    ruler: Rect,
    body: Rect,
    wave: Rect,
    spec: Option<Rect>,
}

/// How much of a lane's height full scale fills each way from the centre
/// line: all of it, so at 1x 0 dB sits exactly on the lane's top and
/// bottom edges (no headroom band; that shows only zoomed out past 0 dB).
pub const WAVE_HALF: f32 = 0.5;

/// How wide the dB ruler at each lane's right edge is (points).
pub const DB_RULER_W: f32 = 30.0;
/// One step of the dB ruler's wheel.
pub const DB_RULER_STEP: f32 = 3.0;
/// How far the dB ruler zooms out past full scale: +12 dB at the top.
pub const DB_RULER_HEADROOM: f32 = 12.0;
/// The amplitude zoom at [`DB_RULER_HEADROOM`] (below 1: zoomed out).
pub const MIN_AMP: f32 = 0.251_188_64;

/// Over the dB ruler (the level marks at the waveform's right edge).
pub fn on_db_ruler(wave: Rect, p: Pos2) -> bool {
    wave.contains(p) && p.x >= wave.right() - DB_RULER_W
}

/// The level at the top of a lane for amplitude zoom `amp` (0 dB at 1x,
/// -6 dB at 2x, +6 dB at 0.5x and so on).
pub fn amp_top_db(amp: f32) -> f32 {
    -20.0 * amp.clamp(MIN_AMP, crate::zoom::MAX_AMP).log10()
}

/// The amplitude zoom after `notches` of wheel over the dB ruler: each
/// notch up zooms in so the top of the lane is the next 3 dB step down
/// (0, -3, -6 ... dB), each notch down zooms back out a step. A zoom off
/// the steps (from Alt+wheel) first lands on the step beyond it. Out past
/// 0 dB it goes on (+3, +6 ... dB at the top, the headroom above full
/// scale) up to [`DB_RULER_HEADROOM`]; in, it stops at the deepest whole
/// step [`crate::zoom::MAX_AMP`] allows.
pub fn amp_db_step(amp: f32, notches: f64) -> f32 {
    if notches == 0.0 || !notches.is_finite() {
        return amp;
    }
    let n = (notches.abs().round() as i32).max(1);
    let max_k = (20.0 * crate::zoom::MAX_AMP.log10() / DB_RULER_STEP).floor() as i32;
    let min_k = -((DB_RULER_HEADROOM / DB_RULER_STEP).round() as i32);
    // Steps of zoom in so far, possibly between two.
    let k = -amp_top_db(amp) / DB_RULER_STEP;
    let near = k.round();
    let on_step = (k - near).abs() < 0.01;
    let k = if notches > 0.0 {
        let from = if on_step {
            near as i32
        } else {
            k.floor() as i32
        };
        from + n
    } else {
        let from = if on_step {
            near as i32
        } else {
            k.ceil() as i32
        };
        from - n
    }
    .clamp(min_k, max_k);
    10f32.powf(k as f32 * DB_RULER_STEP / 20.0)
}

/// The level scale's marks for amplitude zoom `amp` in a half-lane
/// `half` pixels tall: (dB, pixels from the centre line), loudest first.
/// Marks run from +12 dB (seen when zoomed out past full scale) down to
/// -60 dB (seen when zoomed in), so there are marks at every zoom; the
/// caller leaves out those off the lane or too close together.
pub fn level_marks(amp: f32, half: f32) -> Vec<(f32, f32)> {
    const MARKS: [f32; 22] = [
        12.0, 9.0, 6.0, 3.0, 0.0, -3.0, -6.0, -9.0, -12.0, -15.0, -18.0, -21.0, -24.0, -27.0,
        -30.0, -33.0, -36.0, -40.0, -44.0, -48.0, -54.0, -60.0,
    ];
    let amp = amp.clamp(MIN_AMP, crate::zoom::MAX_AMP);
    MARKS
        .iter()
        .map(|&db| (db, 10f32.powf(db / 20.0) * amp * half))
        .collect()
}

/// The frequency under `y` on the spectrum `sa` (the band it is in).
fn freq_at_y(st: &State, sa: Rect, y: f32, nch: usize, ny: f64) -> f64 {
    let nch = nch.clamp(1, SPEC_MAX_CH);
    let lane_h = sa.height() / nch as f32;
    let k = (((y - sa.top()) / lane_h).floor().max(0.0) as usize).min(nch - 1);
    let bottom = sa.top() + lane_h * (k + 1) as f32;
    let frac = ((bottom - y) / lane_h).clamp(0.0, 1.0) as f64;
    st.spec.freq_at(frac, ny)
}

/// Dragging the frequency scale up and down slides through the
/// frequencies at the same zoom (only when zoomed in).
fn freq_scale_drag(ui: &egui::Ui, st: &mut State, sa: Rect) {
    let scale = Rect::from_min_max(pos2(sa.right() - SCALE_W, sa.top()), sa.max);
    let id = ui.id().with("af2-freq-scale");
    // Not zoomed in, the scale has nothing to slide, and over a spectral
    // selection the selection tools take the pointer: selections reach
    // behind the numbers and their edges there can be grabbed.
    let ours = ui.ctx().dragged_id() == Some(id);
    let hover = ui.ctx().pointer_hover_pos().filter(|p| scale.contains(*p));
    if !st.spec.zoomed()
        || !ours && hover.is_some_and(|p| crate::spectral_select::takes_pointer(st, sa, p))
    {
        return;
    }
    let r = ui.interact(scale, id, Sense::drag());
    if r.hovered() || r.dragged() {
        ui.ctx().set_cursor_icon(if r.dragged() {
            egui::CursorIcon::Grabbing
        } else {
            egui::CursorIcon::Grab
        });
    }
    if r.dragged() {
        let nch = st
            .doc()
            .map_or(1, |d| d.buf.num_channels())
            .clamp(1, SPEC_MAX_CH);
        let band = sa.height() / nch as f32;
        let ny = st.doc().map_or(24_000.0, |d| d.buf.rate as f64 / 2.0);
        let dy = r.drag_delta().y;
        if dy != 0.0 {
            st.spec.pan((dy / band.max(1.0)) as f64, ny);
        }
    }
}

/// The mouse wheel over the Waveform editor: the table in
/// [`crate::zoom::wheel_action`] picks what it does.
/// The brush size after `notches` of wheel: 15 % a notch, within the
/// size slider's 4..120 px.
pub fn brush_wheel(px: f32, notches: f64) -> f32 {
    (px * 1.15f32.powf(notches as f32)).clamp(4.0, 120.0)
}

fn wheel(st: &mut State, a: &Areas, hp: Pos2, w: crate::zoom::WheelInput) {
    use crate::zoom::{Anchor, Region, WheelAction};
    // The dB ruler at the waveform's right edge: the wheel (plain or Alt)
    // zooms the amplitude in 3 dB steps. Ctrl still zooms time and a
    // sideways or Shift wheel still scrolls.
    if on_db_ruler(a.wave, hp) && !w.mods.ctrl && !w.mods.shift && !w.sideways {
        if let Some(d) = st.doc_mut() {
            d.amp = amp_db_step(d.amp, w.notches());
        }
        return;
    }
    let region = if a.overview.contains(hp) {
        Region::Overview
    } else if a.ruler.contains(hp) {
        Region::WaveRuler
    } else if a
        .spec
        .is_some_and(|sa| sa.contains(hp) && hp.x >= sa.right() - SCALE_W)
    {
        Region::FreqScale
    } else if a.spec.is_some_and(|sa| sa.contains(hp)) {
        Region::Spectrum
    } else {
        Region::Wave
    };
    let prefs = st.zoom;
    let pos = st.position();
    let lim = st.doc_limits();
    let notches = w.notches();
    // With the brush (or Spot Repair) over the spectrum, the plain wheel
    // sizes the brush: away from you is bigger.
    if region == Region::Spectrum
        && matches!(st.spec_tool(), Some(crate::state::Tool::BrushSelect | crate::state::Tool::SpotRepair))
        && !w.mods.ctrl
        && !w.mods.shift
        && !w.mods.alt
        && !w.sideways
    {
        st.brush_px = brush_wheel(st.brush_px, notches);
        return;
    }
    let action = crate::zoom::wheel_action(region, w.mods, w.sideways, prefs.wheel_zooms_waveform);
    if action == WheelAction::ZoomFreq {
        let Some(sa) = a.spec else { return };
        let Some(d) = st.doc() else { return };
        let (nch, ny) = (d.buf.num_channels(), d.buf.rate as f64 / 2.0);
        let f = freq_at_y(st, sa, hp.y, nch, ny);
        st.spec.zoom(crate::zoom::freq_wheel_factor(notches), f, ny);
        return;
    }
    let Some(d) = st.doc_mut() else { return };
    let dur = d.duration();
    match action {
        WheelAction::ZoomTime(anchor) => {
            // The time under the pointer: on the overview, its place in
            // the file (held inside the view).
            let pointer_t = if region == Region::Overview {
                let t = ((hp.x - a.overview.left()) / a.overview.width()) as f64 * dur;
                t.clamp(d.view.start, d.view.start + d.view.len)
            } else {
                x_to_time(&d.view, a.body, hp.x.min(a.body.right()))
            };
            let t = match anchor {
                Anchor::Pointer => pointer_t,
                Anchor::Setting => {
                    crate::zoom::anchor_time(prefs.wheel_anchor, pointer_t, &d.view, pos)
                }
                Anchor::Center => d.view.start + d.view.len / 2.0,
            };
            d.view.zoom_at(prefs.wheel_factor(w.points), t, &lim);
        }
        WheelAction::ScrollTime => {
            // A plain wheel with zoom off scrolls with its up and down.
            let px = if w.sideways || w.mods.shift {
                w.scroll[0]
            } else {
                w.scroll[1]
            };
            d.view.pan_px(-px as f64, a.body.width() as f64, &lim);
        }
        WheelAction::ZoomAmp => {
            if a.wave.contains(hp)
                || region == Region::WaveRuler
                || a.spec.is_some_and(|s| s.contains(hp))
            {
                // Zoomed out past 0 dB (from the dB ruler): back in by its
                // steps rather than jumping to 1x.
                d.amp = if d.amp < 0.999 {
                    amp_db_step(d.amp, notches)
                } else {
                    crate::zoom::wheel_amp(d.amp, notches)
                };
            }
            return;
        }
        _ => return,
    }
    st.hand_moved_view();
}

/// The spectrum's right-click menu: frequency zoom, scale, resolution.
fn spectrum_menu(ui: &egui::Ui, st: &mut State, resp: &egui::Response, sa: Rect) {
    let id = egui::Id::new("af2-spectrum-menu");
    let ny = st.doc().map_or(24_000.0, |d| d.buf.rate as f64 / 2.0);
    if resp.secondary_clicked() {
        // Where the menu opens, and the frequency there (its zooms keep it
        // in place, as Audiform 1's do).
        let at = resp
            .interact_pointer_pos()
            .filter(|p| sa.contains(*p))
            .map(|p| {
                let bands = st
                    .doc()
                    .map_or(1, |d| d.buf.num_channels().clamp(1, SPEC_MAX_CH));
                let h = sa.height() / bands as f32;
                let k = ((p.y - sa.top()) / h)
                    .floor()
                    .clamp(0.0, bands as f32 - 1.0);
                let bottom = sa.top() + h * (k + 1.0);
                st.spec.freq_at(((bottom - p.y) / h.max(1.0)) as f64, ny)
            });
        ui.data_mut(|d| d.insert_temp(id, at));
    }
    resp.context_menu(|ui| {
        let Some(at) = ui.data(|d| d.get_temp::<Option<f64>>(id)).flatten() else {
            ui.close_menu();
            return;
        };
        // Spectral Repair: heal now with its settings, or set them.
        if ui
            .add_enabled(
                crate::spectral_repair::target(st).is_some() && st.spectral_job.is_none(),
                egui::Button::new(tr("Auto Heal Selection")),
            )
            .clicked()
        {
            crate::spectral_repair::auto_heal(st);
            ui.close_menu();
        }
        crate::spectral_repair::menu_item(ui, st);
        ui.separator();
        if st.doc().is_some_and(|d| !d.spec_sel.is_empty()) {
            if ui.button(tr("Play Selected Area")).clicked() {
                crate::spectral_select::play_selected_area(st);
                ui.close_menu();
            }
            // The selection's frequency edges, typed in (click a value to
            // type it; drag it to slide).
            if let Some((lo, hi)) = st.doc().and_then(|d| d.spec_sel.freq_edges()) {
                let (lo, hi) = (lo.round(), hi.round().min(ny));
                let (mut l, mut h) = (lo, hi);
                egui::Grid::new("af2-spec-edges").num_columns(2).show(ui, |ui| {
                    ui.label(tr("Low edge"));
                    ui.add(egui::DragValue::new(&mut l).range(0.0..=ny).speed(10.0).suffix(" Hz"));
                    ui.end_row();
                    ui.label(tr("High edge"));
                    ui.add(egui::DragValue::new(&mut h).range(0.0..=ny).speed(10.0).suffix(" Hz"));
                    ui.end_row();
                });
                if l != lo || h != hi {
                    let (l, h) = if l != lo { (l.min(h - 1.0).max(0.0), h) } else { (l, h.max(l + 1.0).min(ny)) };
                    if let Some(d) = st.doc_mut() {
                        d.spec_sel.set_freq_edges(l, h);
                    }
                }
            }
            ui.separator();
        }
        let s = &mut st.spec;
        if ui.button(tr("Zoom In (Frequency)")).clicked() {
            s.zoom_step(true, Some(at), ny);
            ui.close_menu();
        }
        if ui
            .add_enabled(
                s.range.is_some(),
                egui::Button::new(tr("Zoom Out (Frequency)")),
            )
            .clicked()
        {
            s.zoom_step(false, Some(at), ny);
            ui.close_menu();
        }
        if ui
            .add_enabled(
                s.range.is_some(),
                egui::Button::new(tr("Zoom Reset (Frequency)")),
            )
            .clicked()
        {
            s.reset_zoom();
            ui.close_menu();
        }
        ui.separator();
        if ui.radio(!s.notes, tr("Hertz")).clicked() {
            s.notes = false;
            ui.close_menu();
        }
        if ui.radio(s.notes, tr("Notes")).clicked() {
            s.notes = true;
            ui.close_menu();
        }
        ui.separator();
        let full_log = s.log_step == crate::zoom::LOG_STEPS;
        let full_lin = s.log_step == 0;
        if ui
            .add_enabled(!full_log, egui::Button::new(tr("More Logarithmic")))
            .clicked()
        {
            s.more_log();
        }
        if ui
            .add_enabled(!full_lin, egui::Button::new(tr("More Linear")))
            .clicked()
        {
            s.more_linear();
        }
        if ui
            .add_enabled(!full_log, egui::Button::new(tr("Full Logarithmic")))
            .clicked()
        {
            s.log_step = crate::zoom::LOG_STEPS;
            ui.close_menu();
        }
        if ui
            .add_enabled(!full_lin, egui::Button::new(tr("Full Linear")))
            .clicked()
        {
            s.log_step = 0;
            ui.close_menu();
        }
        ui.separator();
        if ui
            .add_enabled(
                s.fft < crate::zoom::FFT_MAX,
                egui::Button::new(tr("Increase Spectral Resolution")),
            )
            .clicked()
        {
            s.finer();
        }
        if ui
            .add_enabled(
                s.fft > crate::zoom::FFT_MIN,
                egui::Button::new(tr("Decrease Spectral Resolution")),
            )
            .clicked()
        {
            s.coarser();
        }
        ui.label(
            egui::RichText::new(format!("Analysis frame: {} samples", s.fft))
                .small()
                .weak(),
        );
        ui.separator();
        crate::spectral_select::colors_menu(ui, st);
    });
}

pub fn channel_name(n: usize, ch: usize) -> &'static str {
    channel_name_in(n, None, ch)
}

/// A channel's short name by the file's WAV speaker mask (`mask`, when
/// known and naming every channel), else by the usual mask for its
/// channel count.
pub fn channel_name_in(n: usize, mask: Option<u32>, ch: usize) -> &'static str {
    match n {
        1 => return "M",
        2 => return ["L", "R"].get(ch).copied().unwrap_or("·"),
        _ => {}
    }
    let mask = mask
        .filter(|m| m.count_ones() as usize == n)
        .unwrap_or_else(|| af2_io::export::wav::default_channel_mask(n as u16));
    if mask.count_ones() as usize != n {
        return "·";
    }
    // With side channels, the back pair is the rear pair.
    let sides = mask & 0x600 != 0;
    let Some(bit) = (0..18).filter(|b| mask & (1 << b) != 0).nth(ch) else {
        return "·";
    };
    match bit {
        0 => "L",
        1 => "R",
        2 => "C",
        3 => "LFE",
        4 if sides => "Lb",
        4 => "Ls",
        5 if sides => "Rb",
        5 => "Rs",
        6 => "Lc",
        7 => "Rc",
        8 => "Cb",
        9 => "Ls",
        10 => "Rs",
        11 => "Tc",
        12 => "Ltf",
        13 => "Tfc",
        14 => "Rtf",
        15 => "Ltb",
        16 => "Tbc",
        _ => "Rtb",
    }
}

/// [`channel_name_in`] spelled out, for hover hints.
pub fn channel_long_name_in(n: usize, mask: Option<u32>, ch: usize) -> String {
    let name = match channel_name_in(n, mask, ch) {
        "M" => "Mono",
        "L" => "Left",
        "R" => "Right",
        "C" => "Centre",
        "LFE" => "LFE",
        "Ls" => "Left surround",
        "Rs" => "Right surround",
        "Lb" => "Left back",
        "Rb" => "Right back",
        "Ltf" => "Left top front",
        "Rtf" => "Right top front",
        "Ltb" => "Left top back",
        "Rtb" => "Right top back",
        "Lc" => "Left of centre",
        "Rc" => "Right of centre",
        "Cb" => "Centre back",
        "Tc" => "Top centre",
        "Tfc" => "Top front centre",
        "Tbc" => "Top back centre",
        _ => return format!("Channel {}", ch + 1),
    };
    name.to_string()
}

/// The playhead: the HUD's laser. The motion and music state come from
/// the shared [`crate::hud::Fx`] the app keeps in egui's memory each frame.
/// The view while a take is recorded, its end at `end` seconds: seen from
/// the start, it zooms out to keep the whole take in view; zoomed in
/// elsewhere, it scrolls along with the take's end.
pub fn follow_take(v: &mut View, end: f64) {
    if end <= v.start + v.len * 0.95 {
        return;
    }
    if v.start <= 1e-6 {
        v.len = (end * 1.25).max(v.len);
    } else {
        v.start = (end - v.len * 0.8).max(0.0);
    }
}

/// Where the primary button went down, while it is still held.
pub fn held_at(ui: &egui::Ui) -> Option<egui::Pos2> {
    ui.input(|i| {
        i.pointer
            .primary_down()
            .then(|| i.pointer.press_origin())
            .flatten()
    })
}

pub fn playhead(p: &egui::Painter, x: f32, top: f32, bottom: f32, th: &Theme) {
    // The head on the ruler and the line on the same pixel column.
    let x = crate::ruler::pixel_x(p, x);
    let fx: crate::hud::Fx = p
        .ctx()
        .data(|d| d.get_temp(egui::Id::new("af2-fx")))
        .unwrap_or_default();
    crate::hud::laser(p, x, top, bottom, th, &fx);
}

pub fn dashed_v(p: &egui::Painter, x: f32, top: f32, bottom: f32, col: Color32) {
    let mut y = top;
    while y < bottom {
        p.line_segment(
            [pos2(x, y), pos2(x, (y + 5.0).min(bottom))],
            Stroke::new(1.0_f32, col),
        );
        y += 9.0;
    }
}

pub fn empty_state(ui: &mut egui::Ui, th: &Theme, title: &str, hint: &str) {
    let rect = ui.available_rect_before_wrap();
    let p = ui.painter_at(rect);
    p.rect_filled(rect, Rounding::ZERO, c(th.wave_background));
    // A faint decorative wave.
    let mid = rect.center().y;
    let pts: Vec<Pos2> = (0..=200)
        .map(|i| {
            let f = i as f32 / 200.0;
            let env = (f * std::f32::consts::PI).sin();
            pos2(
                rect.left() + f * rect.width(),
                mid + (f * 60.0).sin() * env * 40.0 * (f * 7.0).cos(),
            )
        })
        .collect();
    p.add(Shape::line(pts, Stroke::new(2.0_f32, ca(th.accent, 50))));
    p.text(
        rect.center() - vec2(0.0, 70.0),
        Align2::CENTER_CENTER,
        tr(title),
        FontId::proportional(20.0),
        c(th.text),
    );
    p.text(
        rect.center() - vec2(0.0, 44.0),
        Align2::CENTER_CENTER,
        tr(hint),
        FontId::proportional(12.0),
        c(th.text_dim),
    );
    ui.allocate_rect(rect, Sense::hover());
}

#[cfg(test)]
mod spectro_tests {
    use super::*;

    #[test]
    fn alt_or_ctrl_click_on_a_channel_name_solos_it() {
        use crate::wave_channels::ChannelSet;
        let all = ChannelSet::all(8);
        let alt = egui::Modifiers::ALT;
        let c = switch_click(all, 2, alt);
        assert_eq!(c.on(), vec![2], "Alt+click: Center alone");
        assert_eq!(switch_click(c, 2, alt), all, "again: every channel back");
        assert_eq!(switch_click(all, 2, egui::Modifiers::COMMAND).on(), vec![2]);
        assert_eq!(switch_click(all, 2, egui::Modifiers::NONE).on(), vec![0, 1, 3, 4, 5, 6, 7]);
    }

    /// The band painted row by row over threads is the picture the old
    /// column-by-column loop made.
    #[test]
    fn band_matches_the_column_loop() {
        let (cols, rows, bins) = (701usize, 233usize, 1024usize);
        let spec: Vec<Vec<f32>> = (0..cols)
            .map(|x| {
                (0..bins)
                    .map(|b| -140.0 + ((x * 31 + b * 7) % 157) as f32 * 0.9)
                    .collect()
            })
            .collect();
        let row_bins: Vec<(usize, f32)> = (0..rows)
            .map(|y| {
                let b = (bins - 1) as f32 * (1.0 - y as f32 / rows as f32).powi(2);
                (b.floor() as usize, b.fract())
            })
            .collect();
        let lut3: Vec<[u8; 3]> = (0..256)
            .map(|i| [i as u8, (255 - i) as u8, (i * 7 % 256) as u8])
            .collect();
        let lut: Vec<Color32> = lut3
            .iter()
            .map(|&[r, g, b]| Color32::from_rgb(r, g, b))
            .collect();
        let mut old = egui::ColorImage::new([cols, rows], Color32::BLACK);
        for (x, col) in spec.iter().enumerate() {
            for (y, &(b, fr)) in row_bins.iter().enumerate() {
                let b1 = (b + 1).min(bins - 1);
                let db = col[b] + (col[b1] - col[b]) * fr;
                let level = ((db + 110.0) / 100.0).clamp(0.0, 1.0);
                let [r, g, b] = lut3[(level * 255.0).round() as usize];
                old[(x, y)] = Color32::from_rgb(r, g, b);
            }
        }
        for threads in [1, 3, 8] {
            let mut band = vec![Color32::BLACK; cols * rows];
            paint_band(&mut band, &spec, &row_bins, &lut, cols, bins, threads);
            assert!(band == old.pixels, "{threads} threads");
        }
    }
}

#[cfg(test)]
mod wheel_tests {
    use super::*;
    use egui::{pos2, vec2, Event};

    fn run(st: &mut State, caches: &mut Caches, events: Vec<Event>) {
        let ctx_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1600.0, 900.0))),
            events,
            ..Default::default()
        };
        CTX.with(|ctx| {
            let _ = ctx.run(ctx_input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::none())
                    .show(ctx, |ui| editor(ui, st, caches));
            });
        });
    }

    thread_local! { static CTX: egui::Context = egui::Context::default(); }

    fn wheel_at(st: &mut State, caches: &mut Caches, at: egui::Pos2) {
        run(st, caches, vec![Event::PointerMoved(at)]);
        run(st, caches, vec![Event::PointerMoved(at)]);
        run(
            st,
            caches,
            vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, 40.0),
                modifiers: Default::default(),
            }],
        );
        run(st, caches, vec![]);
    }

    fn setup() -> (State, Caches) {
        let mut st = State::new();
        let id = st.add_doc(
            "t.wav".into(),
            None,
            af2_core::AudioBuffer::new(48_000, 1, 48_000 * 10),
        );
        st.current = Some(id);
        st.mode = crate::state::Mode::Waveform;
        st.doc_mut().unwrap().spectral = true;
        (st, Caches::default())
    }

    #[test]
    fn double_clicking_a_channel_name_solos_it_and_back() {
        use crate::wave_channels::ChannelSet;
        let (mut st, mut caches) = (State::new(), Caches::default());
        let id = st.add_doc("s.wav".into(), None, af2_core::AudioBuffer::new(48_000, 6, 48_000));
        st.current = Some(id);
        st.mode = crate::state::Mode::Waveform;
        // (A context of its own: its clock decides what a double-click is.)
        let ctx = egui::Context::default();
        let mut now = 0.0;
        let mut spots = Vec::new();
        let mut frame = |st: &mut State, wait: f64, events: Vec<Event>| {
            now += wait;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1600.0, 900.0))),
                time: Some(now),
                events,
                ..Default::default()
            };
            let o = ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::none()).show(ctx, |ui| editor(ui, st, &mut caches));
            });
            o.shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == "C" => Some(t.visual_bounding_rect().center()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        for _ in 0..3 {
            spots = frame(&mut st, 0.1, vec![]);
        }
        let at = *spots.first().expect("the center channel's name");
        let mut click = |st: &mut State, wait: f64| {
            for (k, pressed) in [(0, true), (1, false)] {
                let b = Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
                frame(st, if k == 0 { wait } else { 0.03 }, vec![Event::PointerMoved(at), b]);
            }
        };
        let on = |st: &State| st.doc().unwrap().chans;
        let all = ChannelSet::all(6);
        click(&mut st, 1.0);
        assert_eq!(on(&st), all.toggle(2), "one click: off");
        click(&mut st, 1.0);
        assert_eq!(on(&st), all, "a slow second one: on again");
        for want in [all.solo(2), all, all.solo(2)] {
            click(&mut st, 1.0);
            click(&mut st, 0.1);
            assert_eq!(on(&st), want);
        }
        // From some other mix of channels too.
        st.doc_mut().unwrap().chans = all.toggle(0).toggle(2);
        click(&mut st, 1.0);
        click(&mut st, 0.1);
        assert_eq!(on(&st), all.solo(2));
    }

    #[test]
    fn a_box_reaches_behind_the_frequency_scale() {
        use egui::PointerButton;
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let (mut st, mut caches) = setup();
        st.tool = crate::state::Tool::BoxSelect;
        if let Some(d) = st.doc_mut() {
            d.view = View { start: 0.0, len: 10.0 };
        }
        let mut drag = |st: &mut State, from: egui::Pos2, to: egui::Pos2| {
            run(st, &mut caches, vec![]);
            run(st, &mut caches, vec![Event::PointerMoved(from)]);
            run(st, &mut caches, vec![press(from, true)]);
            for k in 1..=10 {
                let p = from + (to - from) * (k as f32 / 10.0);
                run(st, &mut caches, vec![Event::PointerMoved(p)]);
            }
            run(st, &mut caches, vec![press(to, false)]);
            run(st, &mut caches, vec![]);
        };
        // Drawn from the middle out over the scale (the right 46 px of
        // 1600): the box goes in behind its numbers.
        drag(&mut st, pos2(800.0, 700.0), pos2(1590.0, 650.0));
        let (_, t1, _, _) = st.doc().unwrap().spec_sel.bounds().expect("a box");
        let scale_t = (1600.0 - SCALE_W) as f64 / 1600.0 * 10.0;
        assert!(t1 > scale_t + 0.1, "past where the numbers start: {t1} vs {scale_t}");
        // Its edge there grabs: dragged back to the middle of the screen.
        let x = (t1 / 10.0 * 1600.0) as f32;
        drag(&mut st, pos2(x, 680.0), pos2(1200.0, 680.0));
        let (_, t2, _, _) = st.doc().unwrap().spec_sel.bounds().unwrap();
        assert!((t2 - 7.5).abs() < 0.05, "the edge moved: {t2}");
    }

    #[test]
    fn the_wheel_sizes_the_brush_over_the_spectrum() {
        let (mut st, mut caches) = setup();
        st.tool = crate::state::Tool::BrushSelect;
        st.brush_px = 24.0;
        let spec = st.spec;
        wheel_at(&mut st, &mut caches, pos2(800.0, 750.0));
        assert!(st.brush_px > 24.0, "bigger: {}", st.brush_px);
        assert_eq!(st.spec, spec, "no frequency zoom with the brush");
        assert_eq!(brush_wheel(118.0, 3.0), 120.0);
        assert_eq!(brush_wheel(5.0, -3.0), 4.0);
    }

    #[test]
    fn the_view_follows_a_take_being_recorded() {
        // From the start: zooms out to keep the whole take.
        let mut v = View {
            start: 0.0,
            len: 2.0,
        };
        follow_take(&mut v, 3.0);
        assert!(v.start == 0.0 && v.len >= 3.0, "{v:?}");
        // Zoomed in further on: scrolls with the take's end.
        let mut v = View {
            start: 10.0,
            len: 2.0,
        };
        follow_take(&mut v, 12.5);
        assert!(
            v.start > 10.0 && v.start + v.len > 12.5 && (v.len - 2.0).abs() < 1e-9,
            "{v:?}"
        );
        // Still in view: left alone.
        let mut v = View {
            start: 0.0,
            len: 10.0,
        };
        follow_take(&mut v, 4.0);
        assert_eq!((v.start, v.len), (0.0, 10.0));
    }

    /// A take's spectrum: a tone shows at its height, in the take's own
    /// stretch of the view, and nothing is made again without news. An
    /// hour of it draws as fast as a minute.
    #[test]
    fn a_take_shows_its_spectrum_as_it_grows() {
        use af2_dsp::live_spectrum::LiveSpectrum;
        let st = setup().0;
        let sa = Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 300.0));
        let ctx = egui::Context::default();
        let (mut s, mut cache) = (LiveSpectrum::new(48_000), None);
        let tone: Vec<f32> = (0..48_000).map(|i| (i as f32 * std::f32::consts::TAU * 3000.0 / 48_000.0).sin() * 0.5).collect();
        let mut draw = |s: &LiveSpectrum, v: View| {
            let out = ctx.run(Default::default(), |ctx| {
                draw_live_spectrum(&ctx.debug_painter(), &st, &mut cache, sa, &v, 2.0, &[s]);
            });
            let pics = out.textures_delta.set.into_iter().filter_map(|(id, d)| match d.image {
                egui::ImageData::Color(c) if id != egui::TextureId::default() => Some((*c).clone()),
                _ => None,
            });
            (pics.last(), out.shapes.len())
        };
        let v = View { start: 0.0, len: 10.0 };
        assert_eq!(draw(&s, v).1, 0, "nothing yet");
        (0..4).for_each(|_| s.push(&tone));
        let (pic, shapes) = draw(&s, v);
        let pic = pic.expect("a picture");
        assert_eq!(shapes, 1);
        let nch = st.doc().unwrap().buf.num_channels();
        let rows = pic.size[1] / nch;
        let bright = |y: usize| { let p = pic.pixels[y * pic.size[0] + pic.size[0] / 2]; u32::from(p.r()) + u32::from(p.g()) + u32::from(p.b()) };
        let y = (0..rows).max_by_key(|&y| bright(y)).unwrap();
        let ny = f64::from(st.doc().unwrap().buf.rate) / 2.0;
        let hz = st.spec.freq_at(1.0 - (y as f64 + 0.5) / rows as f64, ny);
        assert!((hz - 3000.0).abs() < 500.0, "{hz}");
        assert!(draw(&s, v).0.is_none(), "drawn again for nothing");
        assert_eq!(draw(&s, View { start: 7.0, len: 2.0 }).1, 0, "past the take");
        // An hour.
        (0..3600).for_each(|_| s.push(&tone));
        let t = std::time::Instant::now();
        let (pic, _) = draw(&s, View { start: 0.0, len: 4000.0 });
        let took = t.elapsed();
        assert!(pic.unwrap().size[0] <= 481);
        eprintln!("LIVE an hour drawn in {took:?}");
        assert!(took.as_millis() < 60, "{took:?}");
    }

    #[test]
    fn a_quick_pull_on_a_selection_edge_moves_that_edge() {
        use egui::PointerButton;
        let (mut st, mut caches) = setup();
        st.doc_mut().unwrap().spectral = false;
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let y = 300.0;
        // Make a selection by dragging from x 400 to 900.
        run(
            &mut st,
            &mut caches,
            vec![Event::PointerMoved(pos2(400.0, y))],
        );
        run(&mut st, &mut caches, vec![press(pos2(400.0, y), true)]);
        for x in (420..=900).step_by(20) {
            run(
                &mut st,
                &mut caches,
                vec![Event::PointerMoved(pos2(x as f32, y))],
            );
        }
        run(&mut st, &mut caches, vec![press(pos2(900.0, y), false)]);
        run(&mut st, &mut caches, vec![]);
        let (a, b) = st.doc().unwrap().sel.expect("a selection");
        // Grab its right edge and pull away fast: the first move is already
        // past the grab distance.
        run(
            &mut st,
            &mut caches,
            vec![Event::PointerMoved(pos2(900.0, y))],
        );
        run(&mut st, &mut caches, vec![press(pos2(900.0, y), true)]);
        for x in [914.0, 940.0, 980.0, 1100.0] {
            run(&mut st, &mut caches, vec![Event::PointerMoved(pos2(x, y))]);
        }
        run(&mut st, &mut caches, vec![press(pos2(1100.0, y), false)]);
        run(&mut st, &mut caches, vec![]);
        let (a2, b2) = st.doc().unwrap().sel.expect("still a selection");
        assert!((a2 - a).abs() < 1e-6, "the start stays put: {a} -> {a2}");
        assert!(b2 > b + 0.1, "the end moved out: {b} -> {b2}");
    }

    #[test]
    fn the_wheel_on_the_frequency_scale_zooms_frequency() {
        let (mut st, mut caches) = setup();
        wheel_at(&mut st, &mut caches, pos2(1580.0, 800.0));
        assert!(st.spec.zoomed(), "zoomed in: {:?}", st.spec.range);
    }

    #[test]
    fn the_wheel_over_the_spectrum_zooms_frequency() {
        let (mut st, mut caches) = setup();
        wheel_at(&mut st, &mut caches, pos2(800.0, 800.0));
        assert!(st.spec.zoomed(), "zoomed in: {:?}", st.spec.range);
    }

    #[test]
    fn the_db_ruler_wheel_steps_3_db() {
        let top = |amp: f32| (amp_top_db(amp) * 100.0).round() / 100.0;
        // In from 0 dB: -3, -6, -9 ... at the top.
        let mut amp = 1.0;
        for want in [-3.0, -6.0, -9.0, -12.0] {
            amp = amp_db_step(amp, 1.0);
            assert_eq!(top(amp), want);
        }
        // Out again, past 0 dB to the headroom above full scale, and no
        // further than +12 dB.
        amp = amp_db_step(amp, -1.0);
        assert_eq!(top(amp), -9.0);
        assert_eq!(top(amp_db_step(amp, -3.0)), 0.0);
        assert_eq!(top(amp_db_step(1.0, -1.0)), 3.0);
        assert_eq!(top(amp_db_step(1.0, -4.0)), 12.0);
        assert_eq!(top(amp_db_step(amp, -50.0)), 12.0);
        assert_eq!(top(amp_db_step(MIN_AMP, 1.0)), 9.0);
        // Two notches at once: two steps; a small trackpad nudge: one.
        assert_eq!(top(amp_db_step(1.0, 2.0)), -6.0);
        assert_eq!(top(amp_db_step(1.0, 0.1)), -3.0);
        assert_eq!(amp_db_step(2.0, 0.0), 2.0);
        // Deepest whole step within MAX_AMP (16x = 24.08 dB): -24 dB.
        assert_eq!(top(amp_db_step(1.0, 50.0)), -24.0);
        assert!(amp_db_step(1.0, 50.0) <= crate::zoom::MAX_AMP);
        // Alt+wheel's 2x (-6.02 dB) counts as the -6 step.
        assert_eq!(top(amp_db_step(2.0, 1.0)), -9.0);
        assert_eq!(top(amp_db_step(2.0, -1.0)), -3.0);
        // Off the steps (2.5x = -7.96 dB): in lands on -9, out on -6.
        assert_eq!(top(amp_db_step(2.5, 1.0)), -9.0);
        assert_eq!(top(amp_db_step(2.5, -1.0)), -6.0);
        assert_eq!(top(amp_db_step(1.5, -1.0)), -3.0);
        assert_eq!(top(amp_db_step(1.5, 1.0)), -6.0);
    }

    #[test]
    fn the_db_ruler_has_marks_past_full_scale_and_deep_down() {
        let half = 100.0;
        let seen = |amp: f32| -> Vec<f32> {
            level_marks(amp, half)
                .into_iter()
                .filter(|&(_, g)| g <= half + 0.01)
                .map(|(db, _)| db)
                .collect()
        };
        // Zoomed out to +12 dB: the headroom marks show, 0 dB at a quarter.
        let out = seen(MIN_AMP);
        for db in [12.0, 9.0, 6.0, 3.0, 0.0] {
            assert!(out.contains(&db), "{db} in {out:?}");
        }
        let zero = level_marks(MIN_AMP, half)
            .into_iter()
            .find(|m| m.0 == 0.0)
            .unwrap();
        assert!((zero.1 - 25.1).abs() < 0.2, "{zero:?}");
        // At 1x nothing above full scale; zoomed all the way in, marks far
        // below -24 dB.
        assert!(!seen(1.0).iter().any(|&db| db > 0.0));
        let deep = seen(crate::zoom::MAX_AMP);
        assert!(deep.contains(&-48.0) && !deep.contains(&-21.0), "{deep:?}");
    }

    #[test]
    fn full_scale_is_edge_to_edge_at_1x() {
        // A 200-point lane: 0 dB lands exactly on its top and bottom edges,
        // with nothing above it at the usual zoom.
        let lane_h = 200.0;
        let half = lane_h * WAVE_HALF;
        let zero = level_marks(1.0, half)
            .into_iter()
            .find(|m| m.0 == 0.0)
            .unwrap();
        assert!((zero.1 - lane_h / 2.0).abs() < 1e-3, "{zero:?}");
        assert!(level_marks(1.0, half)
            .iter()
            .filter(|m| m.1 <= lane_h / 2.0 + 0.01)
            .all(|m| m.0 <= 0.0));
        // Zoomed out one step, the headroom shows: 0 dB comes in from the edge.
        let out = amp_db_step(1.0, -1.0);
        let zero = level_marks(out, half)
            .into_iter()
            .find(|m| m.0 == 0.0)
            .unwrap();
        assert!(zero.1 < lane_h / 2.0 - 10.0, "{zero:?}");
    }

    #[test]
    fn the_wheel_over_the_db_ruler_zooms_the_amplitude() {
        let (mut st, mut caches) = setup();
        st.doc_mut().unwrap().spectral = false;
        // Plain wheel over the ruler at the right edge: one 3 dB step.
        wheel_at(&mut st, &mut caches, pos2(1590.0, 300.0));
        let amp = st.doc().unwrap().amp;
        assert!((amp_top_db(amp) + 3.0).abs() < 0.01, "amp {amp}");
        // Over the waveform itself the plain wheel does not touch it.
        wheel_at(&mut st, &mut caches, pos2(800.0, 300.0));
        assert_eq!(st.doc().unwrap().amp, amp);
    }
}

/// While recording into this file: the take so far, a low-resolution
/// waveform growing from where recording began, over what it replaces.
fn live_take(p: &egui::Painter, st: &State, wave: Rect, v: &View) {
    let Some(crate::state::RecordTarget::File(doc, at)) = st.recording_target else {
        return;
    };
    if st.current != Some(doc) {
        return;
    }
    live_take_at(p, st, wave, v, at);
}

/// A take's spectrum as last drawn.
pub struct LivePicture {
    tex: egui::TextureHandle,
    /// What it was drawn from.
    key: u64,
    /// The colours of its last column, top down.
    edge: Vec<[u8; 3]>,
}

/// While recording into this file: the take's spectrum so far, coarse and
/// light to make, over what it replaces. The full one is made when the
/// recording stops. Gives the colours under the frequency scale where the
/// take reaches it.
fn live_spectrum(p: &egui::Painter, st: &State, caches: &mut Caches, sa: Rect, v: &View) -> Option<Vec<[u8; 3]>> {
    let e = st.engine.as_ref().filter(|e| e.is_recording());
    let (Some(e), Some(crate::state::RecordTarget::File(doc, at))) = (e, st.recording_target) else {
        caches.live_spectro = None;
        return None;
    };
    if st.current != Some(doc) {
        return None;
    }
    let mut edge = None;
    e.recording_spectra(|i, chans| {
        if i == 0 {
            edge = draw_live_spectrum(p, st, &mut caches.live_spectro, sa, v, at, chans);
        }
    });
    edge
}

/// A take's spectrum (a channel each in `chans`), recorded from `at`
/// seconds on, in the open file's bands of `sa`. Each picture column
/// stands for a fixed stretch of the take, so it does not shimmer as the
/// view moves, and it is only made again when there is more to show.
pub(crate) fn draw_live_spectrum(
    p: &egui::Painter,
    st: &State,
    cache: &mut Option<LivePicture>,
    sa: Rect,
    v: &View,
    at: f64,
    chans: &[&af2_dsp::live_spectrum::LiveSpectrum],
) -> Option<Vec<[u8; 3]>> {
    use af2_dsp::live_spectrum::{band_at, BANDS};
    use std::hash::{Hash, Hasher};
    let d = st.doc()?;
    let one = chans.first()?;
    let (secs, total) = (one.column_secs(), one.columns());
    let first = ((v.start - at) / secs).floor().max(0.0) as usize;
    let last = (((v.start + v.len - at) / secs).ceil().max(0.0) as usize).min(total);
    if first >= last {
        return None;
    }
    let most = ((sa.width() / 3.0) as usize).clamp(32, 480);
    let step = (last - first).div_ceil(most);
    let (a, b) = (first / step, last.div_ceil(step));
    let nch = d.buf.num_channels().clamp(1, SPEC_MAX_CH);
    let rows = ((sa.height() / nch as f32 / 2.0) as usize).clamp(32, 192);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // (Columns come whole, so the count says what the last one holds.)
    (d.id, at.to_bits(), a, b, step, last, rows, nch, chans.len()).hash(&mut h);
    format!("{}{:?}{:?}{:?}", st.theme.name, st.theme.spectrum, st.spec, st.spec_colors).hash(&mut h);
    let key = h.finish();
    let x = |k: usize| time_to_x(v, sa, at + k as f64 * secs);
    let seen = Rect::from_min_max(
        pos2(time_to_x(v, sa, at).max(sa.left()), sa.top()),
        pos2(x(last).min(sa.right()), sa.bottom()),
    );
    let cols = b - a;
    if cache.as_ref().is_none_or(|c| c.key != key) {
        let lut: Vec<Color32> =
            crate::spectral_select::color_lut(st).iter().map(|&[r, g, b]| Color32::from_rgb(r, g, b)).collect();
        let (ny, top) = (f64::from(d.buf.rate) / 2.0, f64::from(one.rate()) / 2.0);
        // Each row's place between bands (None: over what the input has).
        let places: Vec<Option<(usize, f32)>> = (0..rows)
            .map(|y| {
                let hz = st.spec.freq_at(1.0 - (y as f64 + 0.5) / rows as f64, ny);
                let b = (band_at(hz.max(0.0), one.rate()) - 0.5).clamp(0.0, (BANDS - 1) as f64);
                (hz <= top).then(|| (b as usize, b.fract() as f32))
            })
            .collect();
        let mut img = egui::ColorImage::new([cols, rows * nch], lut[0]);
        // A wide column looks at a few of the take's, so a long take costs
        // no more than a short one.
        const LOOK: usize = 4;
        for lane in 0..nch {
            // As the take goes into the file (record_input::fit_take).
            let from = if nch == 1 { chans } else { std::slice::from_ref(&chans[lane.min(chans.len() - 1)]) };
            for c in 0..cols {
                let (k0, k1) = ((a + c) * step, ((a + c + 1) * step).min(total));
                let looks = (k1 - k0).clamp(1, LOOK);
                let mut sum = [0u32; BANDS];
                for s in from {
                    for l in 0..looks {
                        let col = s.column(k0 + (k1 - k0) * l / looks).unwrap_or(&[0; BANDS]);
                        sum.iter_mut().zip(col).for_each(|(t, v)| *t += u32::from(*v));
                    }
                }
                let n = (looks * from.len()) as f32;
                for (y, place) in places.iter().enumerate() {
                    if let Some((b, f)) = *place {
                        let (lo, hi) = (sum[b] as f32, sum[(b + 1).min(BANDS - 1)] as f32);
                        let level = ((lo + (hi - lo) * f) / n).round() as usize;
                        img.pixels[(lane * rows + y) * cols + c] = lut[level.min(lut.len() - 1)];
                    }
                }
            }
        }
        let edge = img.pixels.chunks(cols).map(|r| [r[cols - 1].r(), r[cols - 1].g(), r[cols - 1].b()]).collect();
        // (Into the same texture, as in `spectrogram_texture`.)
        let tex = match cache.take() {
            Some(mut c) => {
                c.tex.set(img, egui::TextureOptions::LINEAR);
                c.tex
            }
            None => p.ctx().load_texture("live-spectrum", img, egui::TextureOptions::LINEAR),
        };
        *cache = Some(LivePicture { tex, key, edge });
    }
    let c = cache.as_ref()?;
    let whole = Rect::from_min_max(pos2(x(a * step), sa.top()), pos2(x(b * step), sa.bottom()));
    p.with_clip_rect(p.clip_rect().intersect(seen)).image(
        c.tex.id(),
        whole,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    (seen.right() > sa.right() - SCALE_W).then(|| c.edge.clone())
}

/// A take being recorded: each of `lanes` (one or more channels drawn as
/// one) stacked in `r`, the part of it on screen. The take runs from `x0`
/// to `x1`, `len` seconds in bins of `bin` seconds; `half` is how much of
/// a lane's height full scale fills either way.
pub(crate) fn draw_live(
    p: &egui::Painter,
    r: Rect,
    (x0, x1): (f32, f32),
    (len, bin): (f64, f64),
    lanes: &[Vec<&[[f32; 2]]>],
    half: f32,
    stroke: Stroke,
) {
    let h = r.height() / lanes.len().max(1) as f32;
    let px_secs = if x1 > x0 { len / f64::from(x1 - x0) } else { len };
    for (k, chans) in lanes.iter().enumerate() {
        let mid = r.top() + h * (k as f32 + 0.5);
        for px in (r.left().floor() as i32)..(r.right().ceil() as i32) {
            let t0 = f64::from(px as f32 - x0) * px_secs;
            let a = (t0 / bin).floor().max(0.0) as usize;
            let b = (((t0 + px_secs) / bin).ceil() as usize).max(a + 1);
            let (mut lo, mut hi) = (0.0f32, 0.0f32);
            let mut any = false;
            for c in chans {
                // (Past what has been recorded so far there is nothing.)
                for pk in c.get(a..b.min(c.len())).unwrap_or_default() {
                    lo = lo.min(pk[0]);
                    hi = hi.max(pk[1]);
                    any = true;
                }
            }
            if !any {
                break;
            }
            let (y0, y1) = (mid - hi.min(1.0) * h * half, mid - lo.max(-1.0) * h * half);
            let x = px as f32 + 0.5;
            p.line_segment([pos2(x, y0), pos2(x, y1.max(y0 + 1.0))], stroke);
        }
    }
}

/// The take being recorded, from `at` seconds on the view `v` over `wave`.
fn live_take_at(p: &egui::Painter, st: &State, wave: Rect, v: &View, at: f64) {
    let Some(e) = st.engine.as_ref().filter(|e| e.is_recording()) else {
        return;
    };
    let rec = Color32::from_rgb(230, 70, 70);
    e.recording_live(|i, rate, chans| {
        let bins = chans.first().map_or(0, Vec::len);
        if i != 0 || bins == 0 || rate == 0 {
            return;
        }
        let bin = af2_engine::RECORD_LIVE_BIN as f64 / rate as f64;
        let len = bins as f64 * bin;
        let (x0, x1) = (time_to_x(v, wave, at), time_to_x(v, wave, at + len));
        let r = Rect::from_min_max(
            pos2(x0.max(wave.left()), wave.top()),
            pos2(x1.min(wave.right()), wave.bottom()),
        );
        if r.width() <= 0.0 {
            return;
        }
        // Covers what is being recorded over.
        p.rect_filled(r, Rounding::ZERO, Color32::from_black_alpha(170));
        p.rect_filled(r, Rounding::ZERO, rec.gamma_multiply(0.12));
        // In the file's own lanes, as the take goes into them
        // (record_input::fit_take).
        let n = st.doc().map_or(1, |d| d.buf.num_channels().max(1));
        let lanes: Vec<Vec<&[[f32; 2]]>> = if n == 1 {
            vec![chans.iter().map(Vec::as_slice).collect()]
        } else {
            (0..n).map(|k| vec![chans[k.min(chans.len() - 1)].as_slice()]).collect()
        };
        draw_live(p, r, (x0, x1), (len, bin), &lanes, WAVE_HALF, Stroke::new(1.0_f32, rec));
        p.text(
            r.left_top() + vec2(6.0, 4.0),
            Align2::LEFT_TOP,
            "Recording",
            FontId::proportional(10.0),
            rec,
        );
    });
}
