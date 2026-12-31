// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Transkun (Yujia Yan and Zhiyao Duan, "Scoring Time Intervals Using
//! Non-Hierarchical Transformer for Automatic Piano Transcription", ISMIR
//! 2024): a piano recording to its notes and pedals. Written from the paper
//! and the published description of the model, not from its code.
//!
//! The recording is heard in 16-second segments, one every eight seconds.
//! Each becomes log-mel spectra through six windows (a Hann and five the
//! model learned); a small convolutional network makes patches of eight
//! frames by four mels; six transformer layers look along frequency, then
//! time, over the patches and one extra row per key and pedal. Those rows
//! give, for every stretch of time on every key, a score for being one
//! note, and the best set of notes that don't overlap is found exactly
//! (`best_path`; a semi-Markov Viterbi). Two small networks then give each
//! note's velocity and where inside the frames it starts and ends.
//!
//! The network runs on the graphics card (`transkun_gpu.rs`) or here, on
//! the processor.

use std::path::Path;

use rayon::prelude::*;
use rustfft::num_complex::Complex32;

use crate::cpu_transformer::{mm, mm_t, softmax_row};
use crate::mdx23c::gelu;
use crate::pth::Tensors;
use crate::roformer::{R, W};

pub const RATE: u32 = 44_100;
pub(crate) const HOP: usize = 1024;
pub(crate) const WIN: usize = 4096;
pub(crate) const MELS: usize = 229;
pub(crate) const WINS: usize = 6;
/// One segment, in samples and in frames.
const SEGMENT: usize = 16 * RATE as usize;
pub(crate) const FRAMES: usize = SEGMENT.div_ceil(HOP) + 1;
/// Silence put before and after the recording.
const PAD: usize = 8 * RATE as usize;
/// From one segment to the next, in frames (a little over eight seconds).
const STEP: usize = PAD.div_ceil(HOP);
/// The sustain and soft pedals, then the keys 21 to 108.
pub(crate) const TRACKS: usize = 90;
pub(crate) const DIM: usize = 256;
pub(crate) const HEADS: usize = 8;
pub(crate) const DIM_HEAD: usize = DIM / HEADS;
/// Patches along time and frequency, each with the network's own extra one.
pub(crate) const PT: usize = (FRAMES + 7).div_ceil(8) + 1;
pub(crate) const PF: usize = 232 / 4 + 1;
/// The transformer's rows along frequency: patches, then the tracks.
pub(crate) const ROWS: usize = PF + TRACKS;
/// Frames made of each patch.
pub(crate) const UP: usize = 8;
/// The zeros around the second convolution's picture, which round it up to
/// whole patches: above and below, left and right.
pub(crate) const ROUND_UP: [(usize, usize); 2] = [(5, 4), (3, 2)];

/// What track `i` is: a key, or minus the pedal's controller number.
fn track_pitch(i: usize) -> i32 {
    match i {
        0 => -64,
        1 => -67,
        _ => i as i32 + 19,
    }
}

/// A note, or a pedal held down (its `pitch` is minus the controller
/// number: -64 sustain, -67 soft). Times in seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub start: f64,
    pub end: f64,
    pub pitch: i32,
    pub velocity: u8,
    /// Its start, and its end, are inside the segment it was heard in.
    has_onset: bool,
    has_offset: bool,
}

// ------------------------------------------------------- the front end

struct Ears {
    /// The six windows in pairs, as one complex window each: two real
    /// spectra come out of one transform.
    pairs: [Vec<Complex32>; WINS / 2],
    /// Each mel band's first bin and weights.
    mel: Vec<(usize, Vec<f32>)>,
    fft: std::sync::Arc<dyn rustfft::Fft<f32>>,
}

const EPS: f32 = 1e-5;

impl Ears {
    fn load(w: &W) -> R<Ears> {
        let p = "framewiseFeatureExtractor";
        let hann = &w.arr(&format!("{p}.spectrogramExtractor.win"))?.data;
        let sigma = &w.arr(&format!("{p}.spectrogramExtractor.winGen.sigma"))?.data;
        let center = &w.arr(&format!("{p}.spectrogramExtractor.winGen.center"))?.data;
        let bank = w.arr(&format!("{p}.freq2mels"))?;
        let bins = WIN / 2 + 1;
        if hann.len() != WIN || sigma.len() != WINS - 1 || center.len() != WINS - 1 || bank.shape != [bins, MELS] {
            return Err("This Transkun file is of a kind AudiForm 2 doesn't run.".into());
        }
        let sig = |x: f32| 1.0 / (1.0 + (-x).exp());
        let mut wins = vec![hann.clone()];
        for (s, c) in sigma.iter().zip(center) {
            let (s, c) = (sig(*s), sig(*c));
            wins.push(
                (0..WIN)
                    .map(|i| {
                        let z = (i as f32 - WIN as f32 * c) / (s * WIN as f32 / 2.0);
                        (-0.5 * z * z).exp()
                    })
                    .collect(),
            );
        }
        let pairs = std::array::from_fn(|k| {
            wins[2 * k].iter().zip(&wins[2 * k + 1]).map(|(a, b)| Complex32::new(*a, *b)).collect()
        });
        let mel = (0..MELS)
            .map(|m| {
                let row: Vec<f32> = (0..bins).map(|b| bank.data[b * MELS + m]).collect();
                let first = row.iter().position(|v| *v != 0.0).unwrap_or(0);
                let end = row.iter().rposition(|v| *v != 0.0).map_or(first, |l| l + 1);
                (first, row[first..end].to_vec())
            })
            .collect();
        Ok(Ears { pairs, mel, fft: rustfft::FftPlanner::<f32>::new().plan_fft_forward(WIN) })
    }

    /// What the network hears of one segment (one or two channels, each
    /// `SEGMENT` long): (frames, mels, windows).
    fn hear(&self, seg: &[Vec<f32>]) -> Vec<f32> {
        // Level: the mean and spread of the frames as cut, where a sample
        // counts once for each frame it is in.
        let half = WIN / 2;
        let (mut sum, mut sq) = (0f64, 0f64);
        for c in seg {
            for (b, block) in c.chunks(HOP).enumerate() {
                // Samples b·HOP.. are in frames b-1 to b+2.
                let n = (b + 2).min(FRAMES - 1) + 1 - b.saturating_sub(1);
                let (s, q) = block.iter().fold((0f64, 0f64), |(s, q), v| {
                    let v = *v as f64;
                    (s + v, q + v * v)
                });
                sum += s * n as f64;
                sq += q * n as f64;
            }
        }
        let count = (seg.len() * FRAMES * WIN) as f64;
        let mean = sum / count;
        let spread = ((sq - count * mean * mean).max(0.0) / (count - 1.0)).sqrt();
        let (mean, gain) = (mean as f32, 1.0 / (spread as f32 + 1e-8));
        let top = self.mel.iter().map(|(f, w)| f + w.len()).max().unwrap_or(1).max(2);
        let floor = EPS.ln();
        let mut out = vec![0f32; FRAMES * MELS * WINS];
        out.par_chunks_mut(MELS * WINS).enumerate().for_each_init(
            || (vec![Complex32::default(); WIN], vec![Complex32::default(); self.fft.get_inplace_scratch_len()], vec![0f32; top * WINS]),
            |(buf, scratch, power), (t, row)| {
                power.fill(0.0);
                let at = (t * HOP) as isize - half as isize;
                for c in seg {
                    for (k, win) in self.pairs.iter().enumerate() {
                        for (i, (b, w)) in buf.iter_mut().zip(win).enumerate() {
                            let j = at + i as isize;
                            let v = if j >= 0 { c.get(j as usize).copied().unwrap_or(0.0) } else { 0.0 };
                            *b = *w * ((v - mean) * gain);
                        }
                        self.fft.process_with_scratch(buf, scratch);
                        for f in 0..top {
                            let (a, b) = (buf[f], buf[(WIN - f) % WIN].conj());
                            let (x, y) = ((a + b).norm_sqr(), (a - b).norm_sqr());
                            power[2 * k * top + f] += x;
                            power[(2 * k + 1) * top + f] += y;
                        }
                    }
                }
                // Halves (above), the transform's own scale, the channels' mean.
                let scale = 0.25 / WIN as f32 / seg.len() as f32;
                for (m, (first, w)) in self.mel.iter().enumerate() {
                    for k in 0..WINS {
                        let p = &power[k * top + first..];
                        let e: f32 = w.iter().zip(p).map(|(w, p)| w * p).sum::<f32>() * scale;
                        row[m * WINS + k] = ((e + EPS).ln() - floor) / -floor;
                    }
                }
            },
        );
        out
    }
}

// ----------------------------------------------- weights, both networks

/// A linear layer, its weight laid out (in, out).
pub(crate) struct Lin {
    pub w: Vec<f32>,
    pub b: Vec<f32>,
    pub k: usize,
    pub n: usize,
}

fn turned(v: &[f32], rows: usize, cols: usize) -> Vec<f32> {
    let mut t = vec![0f32; rows * cols];
    for r in 0..rows {
        for c in 0..cols {
            t[c * rows + r] = v[r * cols + c];
        }
    }
    t
}

impl Lin {
    fn load(w: &W, name: &str) -> R<Lin> {
        let a = w.arr(&format!("{name}.weight"))?;
        let (n, k) = (a.shape[0], a.len() / a.shape[0]);
        Ok(Lin { w: turned(&a.data, n, k), b: w.arr(&format!("{name}.bias"))?.data.clone(), k, n })
    }
    /// `x` (rows, k) to (rows, n), on this thread.
    fn run(&self, x: &[f32]) -> Vec<f32> {
        let rows = x.len() / self.k;
        let mut y = vec![0f32; rows * self.n];
        mm(rows, self.n, self.k, x, self.k, &self.w, self.n, &mut y, self.n, false);
        for r in y.chunks_mut(self.n) {
            r.iter_mut().zip(&self.b).for_each(|(a, b)| *a += b);
        }
        y
    }
}

/// Two linear layers with a GELU between.
struct Mlp(Lin, Lin);

impl Mlp {
    fn load(w: &W, a: &str, b: &str) -> R<Mlp> {
        Ok(Mlp(Lin::load(w, a)?, Lin::load(w, b)?))
    }
    fn run(&self, x: &[f32]) -> Vec<f32> {
        let mut h = self.0.run(x);
        h.iter_mut().for_each(|v| *v = gelu(*v));
        self.1.run(&h)
    }
}

/// The learned embedding of each of `at`'s places.
fn places(w: &W, p: &str, at: &[Vec<f32>]) -> R<Vec<f32>> {
    let proj = Lin::load(w, &format!("{p}.proj"))?;
    let mlp = Mlp::load(w, &format!("{p}.mlp.0"), &format!("{p}.mlp.3"))?;
    let mut z = proj.run(&at.concat());
    let s = (proj.n as f32 / 2.0).sqrt();
    z.iter_mut().for_each(|v| *v = v.cos() / s);
    Ok(mlp.run(&z))
}

/// A 3 x 3 convolution as PyTorch stores it, with the group norm after it.
pub(crate) struct Conv {
    /// (out, in, 3, 3).
    pub w: Vec<f32>,
    pub b: Vec<f32>,
    pub o: usize,
    pub c: usize,
    pub stride: [usize; 2],
    pub norm: Option<(Vec<f32>, Vec<f32>)>,
}

/// One attention and feed-forward pass (along one axis).
pub(crate) struct Block {
    /// Queries (dim, dim), and keys and values as one layer (dim, 2·dim),
    /// without biases. Both blocks of a layer take the queries from what
    /// has come so far, evened out, and the keys and values from what the
    /// layer was given, as it was.
    pub q: Vec<f32>,
    pub kv: Vec<f32>,
    pub out: Lin,
    pub scale: Vec<f32>,
    pub up: Lin,
    pub down: Lin,
    pub ff_scale: Vec<f32>,
}

impl Block {
    fn load(w: &W, layer: usize, axis: &str) -> R<Block> {
        let p = format!("backbone.encoderLayers.{layer}");
        let (a, f) = (format!("{p}.mhaBlock{axis}"), format!("{p}.fnnBlock{axis}"));
        let mut parts = Vec::new();
        for n in ["q", "k", "v"] {
            let m = w.arr(&format!("{a}.module.{n}_proj_weight"))?;
            if m.shape != [DIM, DIM] {
                return Err("This Transkun file is of a size AudiForm 2 doesn't run.".into());
            }
            parts.push(&m.data);
        }
        Ok(Block {
            q: parts[0].clone(),
            kv: parts[1].chunks(DIM).zip(parts[2].chunks(DIM)).flat_map(|(k, v)| [k, v].concat()).collect(),
            out: Lin::load(w, &format!("{a}.module.out_proj"))?,
            scale: w.arr(&format!("{a}.scale"))?.data.clone(),
            up: Lin::load(w, &format!("{f}.module.0"))?,
            down: Lin::load(w, &format!("{f}.module.3"))?,
            ff_scale: w.arr(&format!("{f}.scale"))?.data.clone(),
        })
    }
}

/// The network's weights, and what doesn't change from segment to segment.
pub(crate) struct Weights {
    /// The first convolution (no norm), then the four that make patches.
    pub convs: Vec<Conv>,
    /// Added after the first convolution: (mels, channels).
    pub mel_places: Vec<f32>,
    /// Added to the patches (PT, PF, dim); what the tracks start as (PT,
    /// TRACKS, dim).
    pub patch_places: Vec<f32>,
    pub track_places: Vec<f32>,
    /// Along frequency, then along time.
    pub layers: Vec<[Block; 2]>,
    /// A patch to its frames: (dim, UP · dim), and the bias (dim).
    pub up: Vec<f32>,
    pub up_b: Vec<f32>,
    /// Frames' features to starts, ends and single-frame scores.
    pub score: Lin,
}

impl Weights {
    fn load(w: &W) -> R<Weights> {
        let conv = |name: &str, norm: Option<&str>, stride| -> R<Conv> {
            let a = w.arr(&format!("backbone.{name}.weight"))?;
            if a.shape.len() != 4 || a.shape[2..] != [3, 3] {
                return Err("This Transkun file is of a kind AudiForm 2 doesn't run.".into());
            }
            Ok(Conv {
                w: a.data.clone(),
                b: w.arr(&format!("backbone.{name}.bias"))?.data.clone(),
                o: a.shape[0],
                c: a.shape[1],
                stride,
                norm: match norm {
                    Some(n) => Some((
                        w.arr(&format!("backbone.{n}.weight"))?.data.clone(),
                        w.arr(&format!("backbone.{n}.bias"))?.data.clone(),
                    )),
                    None => None,
                },
            })
        };
        let convs = vec![
            conv("inputConv", None, [1, 1])?,
            conv("downConv.1", Some("downConv.2"), [2, 1])?,
            conv("downConv.5", Some("downConv.6"), [2, 2])?,
            conv("downConv.9", Some("downConv.10"), [2, 2])?,
            conv("downConv.13", Some("downConv.14"), [1, 1])?,
        ];
        let n = w.count("backbone.encoderLayers");
        if n == 0 || convs[4].o != DIM {
            return Err("This Transkun file is of a size AudiForm 2 doesn't run.".into());
        }
        let grid = |f: &dyn Fn(usize) -> f32, n: usize| -> Vec<Vec<f32>> {
            (0..PT).flat_map(|t| (0..n).map(move |i| (t, i))).map(|(t, i)| vec![t as f32, f(i)]).collect()
        };
        let a = w.arr("backbone.upConv1dSkip.weight")?;
        if a.shape != [DIM, DIM, UP] {
            return Err("This Transkun file is of a size AudiForm 2 doesn't run.".into());
        }
        let mut up = vec![0f32; DIM * UP * DIM];
        for i in 0..DIM {
            for o in 0..DIM {
                for k in 0..UP {
                    up[(i * UP + k) * DIM + o] = a.data[(i * DIM + o) * UP + k];
                }
            }
        }
        let mels: Vec<Vec<f32>> = (0..MELS).map(|f| vec![f as f32]).collect();
        Ok(Weights {
            convs,
            mel_places: places(w, "backbone.posEmbedBuilder", &mels)?,
            patch_places: places(w, "backbone.posEmbedBuilderAttnTF", &grid(&|i| i as f32, PF))?,
            track_places: places(w, "backbone.posEmbedBuilderAttnTE", &grid(&|i| track_pitch(i) as f32, TRACKS))?,
            layers: (0..n).map(|i| Ok([Block::load(w, i, "F")?, Block::load(w, i, "T")?])).collect::<R<_>>()?,
            up,
            up_b: w.arr("backbone.upConv1dSkip.bias")?.data.clone(),
            score: Lin::load(w, "scorer.map.0")?,
        })
    }
}

// --------------------------------------------- the best set of notes

/// The best notes from every frame to the segment's end, for one track.
pub(crate) struct Path1 {
    /// How long the note starting at each frame is (0: none starts).
    pub len: Vec<u32>,
    /// The frame has a note of its own, a single frame long.
    pub single: Vec<bool>,
}

/// `s` (frames, frames): the score of a note from the row's frame to the
/// column's, over its length; `one`: that of a single frame.
fn best_path(s: &[f32], one: &[f32]) -> Path1 {
    let n = one.len();
    let mut q = vec![0f32; n];
    let mut len = vec![0u32; n];
    q[n - 1] = one[n - 1].max(0.0);
    for j in (0..n - 1).rev() {
        let (mut best, mut at) = (q[j + 1], 0);
        let row = &s[j * n..(j + 1) * n];
        for e in j + 1..n {
            let v = q[e] + row[e] * (e - j) as f32;
            if v > best {
                (best, at) = (v, e - j);
            }
        }
        len[j] = at as u32;
        q[j] = best + one[j].max(0.0);
    }
    Path1 { len, single: one.iter().map(|v| *v > 0.0).collect() }
}

/// The notes of the best set from frame `from` on: first and last frame.
fn follow(p: &Path1, from: usize) -> Vec<(usize, usize)> {
    let last = p.single.len() - 1;
    let mut out = Vec::new();
    let mut j = from;
    while j < last {
        if p.single[j] {
            out.push((j, j));
        }
        match p.len[j] as usize {
            0 => j += 1,
            n => {
                out.push((j, j + n));
                j += n;
            }
        }
    }
    if p.single[last] {
        out.push((last, last));
    }
    out
}

// ------------------------------------------- the network, processor

/// (h, w, c), channels last.
struct Image {
    h: usize,
    w: usize,
    c: usize,
    v: Vec<f32>,
}

/// `x` with zeros round it: rows above and below, columns left and right.
impl Conv {
    /// The weights as a matrix for an output's nine inputs side by side,
    /// each with its channels: (9 · c, o).
    pub(crate) fn matrix(&self) -> Vec<f32> {
        let mut m = vec![0f32; 9 * self.c * self.o];
        for o in 0..self.o {
            for c in 0..self.c {
                for t in 0..9 {
                    m[(t * self.c + c) * self.o + o] = self.w[(o * self.c + c) * 9 + t];
                }
            }
        }
        m
    }
}

fn conv(x: &Image, k: &Conv, m: &[f32], pad: [(usize, usize); 2]) -> Image {
    let [(top, below), (left, right)] = pad;
    let (h, w) = ((x.h + top + below - 3) / k.stride[0] + 1, (x.w + left + right - 3) / k.stride[1] + 1);
    let c = x.c;
    let mut v = vec![0f32; h * w * k.o];
    v.par_chunks_mut(w * k.o).enumerate().for_each_init(
        || vec![0f32; w * 9 * c],
        |cols, (r, out)| {
            // Each output's nine inputs side by side, then one product.
            cols.fill(0.0);
            for a in 0..3 {
                let Some(y) = (r * k.stride[0] + a).checked_sub(top).filter(|y| *y < x.h) else { continue };
                for (i, col) in cols.chunks_mut(9 * c).enumerate() {
                    for b in 0..3 {
                        let Some(z) = (i * k.stride[1] + b).checked_sub(left).filter(|z| *z < x.w) else { continue };
                        col[(a * 3 + b) * c..][..c].copy_from_slice(&x.v[(y * x.w + z) * c..][..c]);
                    }
                }
            }
            mm(w, k.o, 9 * c, cols, 9 * c, m, k.o, out, k.o, false);
            for p in out.chunks_mut(k.o) {
                p.iter_mut().zip(&k.b).for_each(|(a, b)| *a += b);
            }
        },
    );
    Image { h, w, c: k.o, v }
}

const GROUPS: usize = 4;

fn group_norm(x: &mut Image, (w, b): &(Vec<f32>, Vec<f32>)) {
    let (c, g) = (x.c, x.c / GROUPS);
    let n = (x.h * x.w * g) as f64;
    let sums = x
        .v
        .par_chunks(c * x.w)
        .map(|row| {
            let mut s = [[0f64; 2]; GROUPS];
            for p in row.chunks(c) {
                for (s, p) in s.iter_mut().zip(p.chunks(g)) {
                    let (a, q) = p.iter().fold((0f32, 0f32), |(a, q), v| (a + v, q + v * v));
                    s[0] += a as f64;
                    s[1] += q as f64;
                }
            }
            s
        })
        .reduce(
            || [[0f64; 2]; GROUPS],
            |a, b| std::array::from_fn(|i| [a[i][0] + b[i][0], a[i][1] + b[i][1]]),
        );
    let fit: Vec<(f32, f32)> = (0..c)
        .map(|i| {
            let [s, q] = sums[i / g];
            let mean = s / n;
            let k = w[i] as f64 / (q / n - mean * mean + 1e-5).sqrt();
            (k as f32, (b[i] as f64 - mean * k) as f32)
        })
        .collect();
    x.v.par_chunks_mut(c * x.w).for_each(|row| {
        for p in row.chunks_mut(c) {
            p.iter_mut().zip(&fit).for_each(|(v, (k, b))| *v = *v * k + b);
        }
    });
}

fn rms(x: &[f32], out: &mut [f32]) {
    let ms = x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32;
    let k = 1.0 / (ms + 1e-6).sqrt();
    out.iter_mut().zip(x).for_each(|(o, v)| *o = v * k);
}

impl Block {
    /// One sequence `x` (rows, dim) in place, listening to `heard`
    /// (n, dim).
    fn sequence(&self, x: &mut [f32], heard: &[f32]) {
        let (rows, n) = (x.len() / DIM, heard.len() / DIM);
        let mut xn = vec![0f32; rows * DIM];
        x.chunks(DIM).zip(xn.chunks_mut(DIM)).for_each(|(a, b)| rms(a, b));
        let mut q = vec![0f32; rows * DIM];
        mm(rows, DIM, DIM, &xn, DIM, &self.q, DIM, &mut q, DIM, false);
        let mut kv = vec![0f32; n * 2 * DIM];
        mm(n, 2 * DIM, DIM, heard, DIM, &self.kv, 2 * DIM, &mut kv, 2 * DIM, false);
        let mut o = vec![0f32; rows * DIM];
        let mut scores = vec![0f32; rows * n];
        let scale = (DIM_HEAD as f32).powf(-0.5);
        for h in 0..HEADS {
            let at = h * DIM_HEAD;
            let (q, k, v) = (&q[at..], &kv[at..], &kv[DIM + at..]);
            let none = gemm::Parallelism::None;
            mm_t(rows, n, DIM_HEAD, q, DIM, k, 1, 2 * DIM as isize, &mut scores, n, false, none);
            scores.chunks_mut(n).for_each(|r| softmax_row(r, scale));
            mm(rows, DIM_HEAD, n, &scores, n, v, 2 * DIM, &mut o[at..], DIM, false);
        }
        let add = |x: &mut [f32], y: &[f32], s: &[f32]| {
            for (x, y) in x.chunks_mut(DIM).zip(y.chunks(DIM)) {
                x.iter_mut().zip(y).zip(s).for_each(|((x, y), s)| *x += y * s);
            }
        };
        add(x, &self.out.run(&o), &self.scale);
        x.chunks(DIM).zip(xn.chunks_mut(DIM)).for_each(|(a, b)| rms(a, b));
        let mut hid = self.up.run(&xn);
        hid.iter_mut().for_each(|v| *v = gelu(*v));
        add(x, &self.down.run(&hid), &self.ff_scale);
    }
}

/// (a, b, dim) laid out (b, a, dim).
fn swapped(x: &[f32], a: usize, b: usize) -> Vec<f32> {
    let mut out = vec![0f32; x.len()];
    out.par_chunks_mut(a * DIM).enumerate().for_each(|(j, o)| {
        for (i, o) in o.chunks_mut(DIM).enumerate() {
            o.copy_from_slice(&x[(i * b + j) * DIM..][..DIM]);
        }
    });
    out
}

struct CpuNet {
    w: Weights,
    /// The convolutions' weights laid out (3 · 3 · in, out).
    m: Vec<Vec<f32>>,
}

impl CpuNet {
    fn new(w: Weights) -> CpuNet {
        let m = w
            .convs
            .iter()
            .map(Conv::matrix)
            .collect();
        CpuNet { w, m }
    }

    /// One segment's features to every track's best notes, and the frames'
    /// own features (TRACKS, FRAMES, dim).
    fn run(&self, heard: Vec<f32>) -> (Vec<Path1>, Vec<f32>) {
        let w = &self.w;
        let mut x = conv(&Image { h: FRAMES, w: MELS, c: WINS, v: heard }, &w.convs[0], &self.m[0], [(1, 1); 2]);
        x.v.par_chunks_mut(w.mel_places.len())
            .for_each(|row| row.iter_mut().zip(&w.mel_places).for_each(|(a, b)| *a += b));
        for (i, (k, m)) in w.convs.iter().zip(&self.m).enumerate().skip(1) {
            // (The zeros that round the picture up to whole patches.)
            let pad = if i == 1 { ROUND_UP } else { [(1, 1); 2] };
            x = conv(&x, k, m, pad);
            if let Some(n) = &k.norm {
                group_norm(&mut x, n);
            }
            if i < 4 {
                x.v.par_iter_mut().with_min_len(4096).for_each(|v| *v = gelu(*v));
            }
        }
        // Rows: patches (the first of each axis empty), then the tracks.
        let mut y = vec![0f32; PT * ROWS * DIM];
        y.par_chunks_mut(ROWS * DIM).enumerate().for_each(|(t, row)| {
            let (patches, tracks) = row.split_at_mut(PF * DIM);
            patches.copy_from_slice(&w.patch_places[t * PF * DIM..][..PF * DIM]);
            tracks.copy_from_slice(&w.track_places[t * TRACKS * DIM..][..TRACKS * DIM]);
            if t > 0 {
                let from = &x.v[(t - 1) * x.w * DIM..][..x.w * DIM];
                patches[DIM..].iter_mut().zip(from).for_each(|(a, b)| *a += b);
            }
        });
        drop(x);
        let last = w.layers.len() - 1;
        for (i, [f, t]) in w.layers.iter().enumerate() {
            // The last layer's patches are never looked at again.
            let keep = if i == last { PF } else { 0 };
            let given = swapped(&y, PT, ROWS);
            y.par_chunks_mut(ROWS * DIM).for_each(|s| {
                let heard = s.to_vec();
                f.sequence(&mut s[keep * DIM..], &heard);
            });
            let mut z = swapped(&y, PT, ROWS);
            let both = z.par_chunks_mut(PT * DIM).zip(given.par_chunks(PT * DIM));
            both.skip(keep).for_each(|(s, heard)| t.sequence(s, heard));
            if i == last {
                y = z;
            } else {
                y = swapped(&z, ROWS, PT);
            }
        }
        let made: Vec<(Path1, Vec<f32>)> = (0..TRACKS)
            .into_par_iter()
            .map(|k| {
                let from = &y[((PF + k) * PT + 1) * DIM..][..(PT - 1) * DIM];
                let mut ctx = vec![0f32; (PT - 1) * UP * DIM];
                mm(PT - 1, UP * DIM, DIM, from, DIM, &w.up, UP * DIM, &mut ctx, UP * DIM, false);
                ctx.truncate(FRAMES * DIM);
                for r in ctx.chunks_mut(DIM) {
                    r.iter_mut().zip(&w.up_b).for_each(|(a, b)| *a += b);
                }
                let sc = w.score.run(&ctx);
                let one: Vec<f32> = sc.chunks(w.score.n).map(|r| r[2 * DIM]).collect();
                let mut s = vec![0f32; FRAMES * FRAMES];
                let none = gemm::Parallelism::None;
                let n = w.score.n;
                // Only notes that end after they start: a strip of rows
                // from its first one's own column on.
                const STRIP: usize = 46;
                for a in (0..FRAMES).step_by(STRIP) {
                    let rows = STRIP.min(FRAMES - a);
                    let (ks, qs) = (&sc[a * n + DIM..], &sc[a * n..]);
                    mm_t(rows, FRAMES - a, DIM, ks, n, qs, 1, n as isize, &mut s[a * (FRAMES + 1)..], FRAMES, false, none);
                }
                let k = 1.0 / (DIM as f32).sqrt();
                s.iter_mut().for_each(|v| *v *= k);
                (best_path(&s, &one), ctx)
            })
            .collect();
        let mut paths = Vec::with_capacity(TRACKS);
        let mut ctx = Vec::with_capacity(TRACKS * FRAMES * DIM);
        for (p, c) in made {
            paths.push(p);
            ctx.extend(c);
        }
        (paths, ctx)
    }
}

// --------------------------------------------------------- the model

enum Net {
    Cpu(Box<CpuNet>),
    Card(Box<crate::transkun_gpu::GpuNet>),
}

pub struct Transkun {
    ears: Ears,
    net: Net,
    velocity: Mlp,
    edges: Mlp,
}

/// The mean of a continuous Bernoulli with this log-odds: where between 0
/// and 1 an edge is.
fn edge_mean(logit: f32) -> f64 {
    let p = (1.0 / (1.0 + (-logit as f64).exp())).clamp(1.2e-7, 1.0 - 1.2e-7);
    if p > 0.499 && p <= 0.501 {
        let x = p - 0.5;
        0.5 + (1.0 / 3.0 + 16.0 / 45.0 * x * x) * x
    } else {
        p / (2.0 * p - 1.0) + 1.0 / ((-p).ln_1p() - p.ln())
    }
}

impl Transkun {
    pub fn load(path: &Path, gpu: bool) -> R<Transkun> {
        Self::from_weights(crate::pth::read(path)?, gpu)
    }

    fn from_weights(t: Tensors, gpu: bool) -> R<Transkun> {
        let w = W(t, false);
        let ears = Ears::load(&w)?;
        let velocity = Mlp::load(&w, "velocityPredictor.0", "velocityPredictor.3")?;
        let edges = Mlp::load(&w, "refinedOFPredictor.0", "refinedOFPredictor.3")?;
        let weights = Weights::load(&w)?;
        let net = if gpu && crate::gpu::available() {
            Net::Card(Box::new(crate::transkun_gpu::GpuNet::new(&weights)))
        } else {
            Net::Cpu(Box::new(CpuNet::new(weights)))
        };
        Ok(Transkun { ears, net, velocity, edges })
    }

    pub fn on_gpu(&self) -> bool {
        matches!(self.net, Net::Card(_))
    }

    /// The notes and pedals of `x` (one or two channels at [`RATE`]), in
    /// order of their starts. `progress` hears 0..1 and answers false to
    /// stop.
    pub fn run(&self, x: &[Vec<f32>], progress: &dyn Fn(f32) -> bool) -> R<Vec<Note>> {
        let len = x.iter().map(Vec::len).max().unwrap_or(0);
        if len == 0 {
            return Ok(Vec::new());
        }
        // A segment without any sound (the last one always is) holds no
        // notes, and leaves nothing for the next to go on from.
        let quiet = |at: usize| {
            let (a, b) = (at.saturating_sub(PAD), (at + SEGMENT).saturating_sub(PAD));
            x.iter().all(|c| c[a.min(c.len())..b.min(c.len())].iter().all(|v| *v == 0.0))
        };
        let starts: Vec<usize> = (0..len + 2 * PAD).step_by(STEP * HOP).filter(|&at| !quiet(at)).collect();
        // The segment from `at` of the recording with PAD zeros before it.
        let cut = |at: usize| -> Vec<Vec<f32>> {
            x.iter()
                .map(|c| {
                    let mut s = vec![0f32; SEGMENT];
                    let (to, from) = (PAD.saturating_sub(at), at.saturating_sub(PAD));
                    let n = SEGMENT.saturating_sub(to).min(c.len().saturating_sub(from));
                    if n > 0 {
                        s[to..to + n].copy_from_slice(&c[from..from + n]);
                    }
                    s
                })
                .collect()
        };
        let mut joined = Joined::default();
        let mut from = vec![PAD / HOP; TRACKS];
        let batch = match &self.net {
            Net::Cpu(_) => 1,
            Net::Card(n) => n.batch(),
        };
        let after_quiet = |at: usize, due: &mut usize, from: &mut [usize]| {
            if at != *due {
                from.fill(0);
            }
            *due = at + STEP * HOP;
        };
        // The next segments' spectra are worked out while the network runs.
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<Vec<f32>>>(1);
            let (starts, cut, ears) = (&starts, &cut, &self.ears);
            scope.spawn(move || {
                for g in starts.chunks(batch) {
                    if tx.send(g.iter().map(|&at| ears.hear(&cut(at))).collect()).is_err() {
                        return;
                    }
                }
            });
            let (mut done, mut due) = (0, 0);
            let prof = std::env::var_os("AF2_PROFILE").is_some();
            let mut took = [std::time::Duration::ZERO; 3];
            for g in starts.chunks(batch) {
                if !progress(done as f32 / starts.len() as f32) {
                    return Err("Cancelled".to_string());
                }
                let clock = std::time::Instant::now();
                let heard = rx.recv().map_err(|_| "The recording's spectra stopped.".to_string())?;
                took[0] += clock.elapsed();
                match &self.net {
                    Net::Cpu(n) => {
                        for (h, &at) in heard.into_iter().zip(g) {
                            let (paths, ctx) = n.run(h);
                            after_quiet(at, &mut due, &mut from);
                            let pick = |rows: &[usize]| -> R<Vec<f32>> {
                                Ok(rows.iter().flat_map(|r| ctx[r * DIM..(r + 1) * DIM].iter().copied()).collect())
                            };
                            self.segment(&paths, &pick, at, &mut from, &mut joined)?;
                        }
                    }
                    Net::Card(n) => {
                        let clock = std::time::Instant::now();
                        let (paths, ctx) = n.run(heard)?;
                        took[1] += clock.elapsed();
                        let clock = std::time::Instant::now();
                        for (i, &at) in g.iter().enumerate() {
                            let pick = |rows: &[usize]| n.pick(&ctx, i, rows);
                            after_quiet(at, &mut due, &mut from);
                            self.segment(&paths[i * TRACKS..(i + 1) * TRACKS], &pick, at, &mut from, &mut joined)?;
                        }
                        took[2] += clock.elapsed();
                    }
                }
                done += g.len();
            }
            if prof {
                eprintln!("waited for spectra {:?}, network {:?}, notes {:?}", took[0], took[1], took[2]);
            }
            progress(1.0);
            Ok(())
        })?;
        Ok(joined.finish())
    }

    /// One segment's notes, joined to those before. `pick` gives rows of the
    /// frames' features; `from` is where each track's notes go on from.
    fn segment(
        &self,
        paths: &[Path1],
        pick: &dyn Fn(&[usize]) -> R<Vec<f32>>,
        at: usize,
        from: &mut [usize],
        joined: &mut Joined,
    ) -> R<()> {
        let found: Vec<Vec<(usize, usize)>> = paths.iter().zip(from.iter()).map(|(p, f)| follow(p, *f)).collect();
        from.fill(0);
        let rows: Vec<usize> = found
            .iter()
            .enumerate()
            .flat_map(|(k, v)| v.iter().flat_map(move |(a, b)| [k * FRAMES + a, k * FRAMES + b]))
            .collect();
        if rows.is_empty() {
            return Ok(());
        }
        let ends = pick(&rows)?;
        if ends.len() != rows.len() * DIM {
            return Err("The network's output was cut short (out of the graphics card's memory?).".into());
        }
        let mut both = Vec::with_capacity(ends.len() / 2 * 3);
        for ab in ends.chunks(2 * DIM) {
            both.extend_from_slice(ab);
            both.extend(ab[..DIM].iter().zip(&ab[DIM..]).map(|(a, b)| a * b));
        }
        let (loud, edges) = rayon::join(|| self.velocity.run(&both), || self.edges.run(&both));
        let mut each = loud.chunks(self.velocity.1.n).zip(edges.chunks(4));
        let frame = HOP as f64 / RATE as f64;
        // The last frame an ending can be told in.
        let last = (SEGMENT as f64 / HOP as f64).round() as usize;
        let begin = at as f64 / RATE as f64 - PAD as f64 / RATE as f64;
        let mut notes = Vec::with_capacity(rows.len() / 2);
        for (k, v) in found.iter().enumerate() {
            let mut end_before = 0f64;
            for &(a, b) in v {
                let (loud, e) = each.next().ok_or("A note was left out.")?;
                let shift = |x: f32| ((edge_mean(x) - 0.5) / 0.99).clamp(-0.5, 0.5);
                let velocity = (0..loud.len()).fold(0, |m, i| if loud[i] > loud[m] { i } else { m });
                let start = ((a as f64 + shift(e[0])) * frame).max(end_before);
                let end = ((b as f64 + shift(e[1])) * frame).max(start + 1e-8);
                end_before = end;
                let has_offset = b < last || e[3] > 0.0;
                if has_offset {
                    from[k] = b.saturating_sub(STEP);
                }
                let start = (start + begin).max(0.0);
                notes.push(Note {
                    start,
                    end: (end + begin).max(start),
                    pitch: track_pitch(k),
                    velocity: velocity as u8,
                    has_onset: a > 0 || e[2] > 0.0,
                    has_offset,
                });
            }
        }
        joined.add(notes);
        Ok(())
    }
}

/// The notes of all the segments so far, by track (`pitch` + 67).
#[derive(Default)]
struct Joined(std::collections::BTreeMap<i32, Vec<Note>>);

impl Joined {
    /// A segment's notes: one that overlaps the last on its key takes its
    /// place, or, when it only goes on from the segment before, lengthens it.
    fn add(&mut self, notes: Vec<Note>) {
        for e in notes {
            let list = self.0.entry(e.pitch).or_default();
            match list.last_mut() {
                Some(l) if e.start < l.end => {
                    if e.has_onset {
                        *l = e;
                    } else {
                        l.has_offset = e.has_offset;
                        l.end = l.end.max(e.end);
                    }
                }
                _ if e.has_onset => list.push(e),
                _ => {}
            }
        }
    }

    fn finish(self) -> Vec<Note> {
        let mut all = Vec::new();
        for mut list in self.0.into_values() {
            if let Some(l) = list.last_mut() {
                l.has_offset = true;
            }
            list.retain(|n| n.has_offset);
            sort(&mut list);
            // No note goes on past the next on its key.
            for i in 1..list.len() {
                list[i - 1].end = list[i - 1].end.min(list[i].start);
            }
            all.extend(list.into_iter().filter(|n| n.start < n.end));
        }
        sort(&mut all);
        all
    }
}

fn sort(v: &mut [Note]) {
    v.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.end.total_cmp(&b.end)).then(a.pitch.cmp(&b.pitch)));
}

#[cfg(test)]
#[path = "transkun_tests.rs"]
mod tests;
