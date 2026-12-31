// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Band-Split and Mel-Band RoFormer (lucidrains' networks, as Music Source
//! Separation Training and UVR run them) with the community variants that
//! other engines often can't run: models trained without the DC bin
//! (`zero_dc`), a normalised STFT, and other mask estimators: four more
//! axial transformer blocks before the heads ("Large"), a Fourier neural
//! operator per band ("FNO"), polar positions ("PolarFormer", `polar.rs`) and a convolutional HyperACE branch beside
//! the heads (v2). Which one a file is comes from its tensor names, as
//! UVR tells them apart.
//!
//! Layout: the stereo spectrum, frequency-major with the two sides
//! interleaved, is cut into bands; each band is normalised and projected
//! to `dim` features; then `depth` pairs of transformers run across time
//! (within each band) and across bands (within each frame), every one
//! with rotary positions and gated heads. A mask estimator per stem turns
//! the features back into a complex mask over the spectrum.
//!
//! Everything runs through Burn: on the graphics card (wgpu) or on the
//! processor (Burn's own CPU backend), the same code for both.

use std::path::Path;

use crate::tensor::{gelu, sigmoid, Dev as Device, T as Tensor};
use rustfft::num_complex::Complex32;
use serde_json::Value;

use crate::polar::Positions;
use crate::pth::{Arr, Tensors};
use crate::stft::{Spec, Stft};

pub type R<T> = Result<T, String>;

/// A checkpoint's tensors, read by name, and whether the layers made of
/// them may work in 16-bit (see [`crate::cores`]).
pub(crate) struct W(pub Tensors, pub bool);

/// Whether the model list lets this model's layers work in 16-bit.
fn half(spec: &Value) -> bool {
    spec["half"].as_bool().unwrap_or(false)
}

impl W {
    pub fn arr(&self, name: &str) -> R<&Arr> {
        self.0.get(name).ok_or_else(|| format!("The model file has no {name}."))
    }
    pub fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }
    pub fn t1(&self, name: &str, d: &Device) -> R<Tensor<1>> {
        let a = self.arr(name)?;
        Ok(Tensor::from_vec(a.data.clone(), [a.len()], d))
    }
    /// How many `prefix.N.` there are.
    pub fn count(&self, prefix: &str) -> usize {
        (0..).take_while(|i| self.0.keys().any(|k| k.starts_with(&format!("{prefix}.{i}.")))).count()
    }
}

/// A linear layer: weight stored transposed (in, out) for `x · W`.
pub(crate) struct Lin {
    pub w: Tensor<2>,
    pub b: Option<Tensor<1>>,
    pub out: usize,
}

impl Lin {
    pub fn load(w: &W, name: &str, d: &Device) -> R<Lin> {
        let a = w.arr(&format!("{name}.weight"))?;
        let (n, k) = (a.shape[0], a.data.len() / a.shape[0]);
        let wt = Tensor::<2>::from_vec(a.data.clone(), [n, k], d).transpose();
        let bname = format!("{name}.bias");
        let b = if w.has(&bname) { Some(w.t1(&bname, d)?) } else { None };
        Ok(Lin { w: if w.1 { wt.to_half() } else { wt }, b, out: n })
    }
    /// Over the last axis of (A, B, k).
    pub fn run(&self, x: Tensor<3>) -> Tensor<3> {
        let [a, b, k] = x.dims();
        let y = x.reshape([a * b, k]).matmul_weights(&self.w);
        let y = match &self.b {
            Some(bias) => y + bias.clone().unsqueeze::<2>(),
            None => y,
        };
        y.reshape([a, b, self.out])
    }
    /// As [`Lin::run`], then the GELU.
    pub fn run_gelu(&self, x: Tensor<3>) -> Tensor<3> {
        let [a, b, k] = x.dims();
        let y = x.reshape([a * b, k]).matmul_weights(&self.w);
        let y = match &self.b {
            Some(bias) => y.one_pass_bias_gelu(bias).unwrap_or_else(|| gelu(y + bias.clone().unsqueeze::<2>())),
            None => gelu(y),
        };
        y.reshape([a, b, self.out])
    }
}

/// lucidrains' RMSNorm: `x / max(|x|, 1e-12) * sqrt(dim) * gamma` over
/// the last axis.
pub(crate) fn rms(x: Tensor<3>, gamma: &Tensor<1>) -> Tensor<3> {
    if let Some(y) = x.one_pass_rms(gamma) {
        return y;
    }
    let dim = x.dims()[2];
    let n = x.clone().powi_scalar(2).sum_dim(2).sqrt().clamp_min(1e-12);
    x / n * (gamma.clone() * (dim as f32).sqrt()).unsqueeze::<3>()
}

/// Upper bound on the numbers one attention step holds (its scores), and
/// on the tokens one transformer step works on, so long sequences are
/// worked through a few at a time.
const SCORE_BUDGET: usize = 96 << 20;
const TOKEN_BUDGET: usize = 1 << 16;

/// A position table on the network's device.
#[derive(Clone)]
enum Turn {
    /// Cosines and sines, each (n, dh).
    Rotary(Tensor<2>, Tensor<2>),
    /// As `polar::table` lays it out.
    Polar(Tensor<3>),
}

struct Attn {
    norm: Tensor<1>,
    qkv: Lin,
    gates: Lin,
    out: Lin,
    pos: Positions,
    /// The position table last worked out, and for how many positions.
    table: std::sync::Mutex<Option<(usize, Turn)>>,
    heads: usize,
    dim_head: usize,
}

struct Ff {
    norm: Tensor<1>,
    up: Lin,
    down: Lin,
}

/// One of lucidrains' transformers: attention and feed-forward layers,
/// with an output norm or not.
pub(crate) struct Transformer {
    layers: Vec<(Attn, Ff)>,
    norm: Option<Tensor<1>>,
    /// On the processor: the same layers in plain Rust (and `layers` empty).
    cpu: Option<crate::cpu_transformer::CpuTransformer>,
}

/// Rotary angles (interleaved pairs, as rotary-embedding-torch): cos and
/// sin for positions 0..n, each (n, 2 * freqs).
fn rotary(freqs: &[f32], n: usize, d: &Device) -> (Tensor<2>, Tensor<2>) {
    let w = freqs.len() * 2;
    let mut c = Vec::with_capacity(n * w);
    let mut s = Vec::with_capacity(n * w);
    for p in 0..n {
        for &f in freqs {
            // As PyTorch: the position times the frequency in single
            // precision, then its cosine and sine.
            let a = p as f32 * f;
            let (sa, ca) = a.sin_cos();
            c.extend_from_slice(&[ca, ca]);
            s.extend_from_slice(&[sa, sa]);
        }
    }
    (
        Tensor::from_vec(c, [n, w], d),
        Tensor::from_vec(s, [n, w], d),
    )
}

/// `x` (B, H, N, D) turned: pairs (a, b) to (a cos - b sin, b cos + a sin).
fn rope(x: Tensor<4>, cos: &Tensor<2>, sin: &Tensor<2>) -> Tensor<4> {
    let [b, h, n, dh] = x.dims();
    let pairs = x.clone().reshape([b, h, n, dh / 2, 2]);
    let a = pairs.clone().narrow(4, 0, 1);
    let c = pairs.narrow(4, 1, 1);
    let turned = Tensor::cat(vec![c.neg(), a], 4).reshape([b, h, n, dh]);
    x * cos.clone().unsqueeze::<4>() + turned * sin.clone().unsqueeze::<4>()
}

/// Whether attention waits for the card after each step (see `Attn::forward`
/// and `Attn::blocks`).
fn attn_wait() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("AF2_ATTN_WAIT").map(|v| v != "0").unwrap_or(true))
}

impl Attn {
    fn load(w: &W, p: &str, heads: usize, dim_head: usize, d: &Device) -> R<Attn> {
        Ok(Attn {
            norm: w.t1(&format!("{p}.norm.gamma"), d)?,
            qkv: Lin::load(w, &format!("{p}.to_qkv"), d)?,
            gates: Lin::load(w, &format!("{p}.to_gates"), d)?,
            out: Lin::load(w, &format!("{p}.to_out.0"), d)?,
            pos: Positions::load(w, p)?,
            table: Default::default(),
            heads,
            dim_head,
        })
    }

    /// The table that turns `n` positions; kept, as chunk after chunk has
    /// the same length.
    fn turn(&self, n: usize, d: &Device) -> Turn {
        let mut kept = self.table.lock().unwrap_or_else(|e| e.into_inner());
        match kept.as_ref() {
            Some((m, t)) if *m == n => t.clone(),
            _ => {
                let t = match &self.pos {
                    Positions::Rotary(f) => {
                        let (c, s) = rotary(f, n, d);
                        Turn::Rotary(c, s)
                    }
                    Positions::Polar { inv, bias } => Turn::Polar(Tensor::from_vec(
                        crate::polar::table(inv, bias, self.heads, n),
                        [self.heads + 1, n, 2 * self.dim_head],
                        d,
                    )),
                };
                *kept = Some((n, t.clone()));
                t
            }
        }
    }

    /// Queries, keys and values (B, H, N, ·) out of the joined ones.
    fn parts(&self, qkv: Tensor<3>, turn: &Turn) -> [Tensor<4>; 3] {
        let [b, n, _] = qkv.dims();
        let (h, dh) = (self.heads, self.dim_head);
        let part = |i: usize| qkv.clone().narrow(2, i * h * dh, h * dh).reshape([b, n, h, dh]).swap_dims(1, 2);
        match turn {
            Turn::Rotary(c, s) => {
                qkv.split_rope(c, s, h, dh).unwrap_or_else(|| [rope(part(0), c, s), rope(part(1), c, s), part(2)])
            }
            Turn::Polar(t) => qkv.split_polar(t, h, dh).unwrap_or_else(|| {
                let d = qkv.device();
                let (q, k) = crate::polar::split_plain(&qkv.clone().into_vec(), &t.clone().into_vec(), b, n, h, dh);
                let wide = |v| Tensor::from_vec(v, [b, h, n, 2 * dh], &d);
                [wide(q), wide(k), part(2)]
            }),
        }
    }

    /// (B, N, dim) to the attention's output (B, N, dim), no residual.
    fn forward(&self, x: Tensor<3>, turn: &Turn) -> Tensor<3> {
        let [b, n, _] = x.dims();
        let (h, dh) = (self.heads, self.dim_head);
        let xn = rms(x, &self.norm);
        let [q, k, v] = self.parts(self.qkv.run(xn.clone()), turn);
        let scale = (dh as f32).powf(-0.5);
        let o = match q.flash_attention(&k, &v, scale) {
            Some(o) => {
                // Let the card finish before more is queued (as in `blocks`):
                // without it whole songs ran 1.5 times slower, at random.
                if attn_wait() {
                    o.wait_done();
                }
                o
            }
            None => self.blocks(q, k.swap_dims(2, 3), v, scale),
        };
        let gates = self.gates.run(xn);
        let o = o.one_pass_gate(&gates).unwrap_or_else(|| {
            let gates = sigmoid(gates).swap_dims(1, 2).unsqueeze_dim::<4>(3); // b h n 1
            (o * gates).swap_dims(1, 2).reshape([b, n, h * dh])
        });
        self.out.run(o)
    }

    /// The attention a few sequences at a time through Burn: scores, softmax,
    /// product with `v` (`k` already transposed).
    fn blocks(&self, q: Tensor<4>, k: Tensor<4>, v: Tensor<4>, scale: f32) -> Tensor<4> {
        let [b, h, n, _] = q.dims();
        // A few sequences at a time: the scores grow as N².
        let per = (SCORE_BUDGET / (h * n * n)).clamp(1, b);
        let mut outs = Vec::new();
        let mut s = 0;
        while s < b {
            let g = per.min(b - s);
            let sc = q.clone().narrow(0, s, g).matmul(k.clone().narrow(0, s, g));
            let o = sc.scaled_softmax(scale).matmul(v.clone().narrow(0, s, g));
            s += g;
            // Let the card finish each block of sequences before the next
            // is queued: with several blocks' scores queued at once, the
            // card ran some chunks 3-5 times slower, at random (from 4.3 s
            // up to 24 s each). Waiting costs about 0.3 s a chunk and ends
            // that. `AF2_ATTN_WAIT=0` turns it off.
            if s < b && attn_wait() {
                o.wait_done();
            }
            outs.push(o);
        }
        if outs.len() == 1 { outs.pop().unwrap() } else { Tensor::cat(outs, 0) }
    }
}

impl Ff {
    fn load(w: &W, p: &str, d: &Device) -> R<Ff> {
        Ok(Ff {
            norm: w.t1(&format!("{p}.net.0.gamma"), d)?,
            up: Lin::load(w, &format!("{p}.net.1"), d)?,
            down: Lin::load(w, &format!("{p}.net.4"), d)?,
        })
    }
    fn forward(&self, x: Tensor<3>) -> Tensor<3> {
        self.down.run(self.up.run_gelu(rms(x, &self.norm)))
    }
}

impl Transformer {
    pub fn load(w: &W, p: &str, heads: usize, dim_head: usize, d: &Device) -> R<Transformer> {
        let n = w.count(&format!("{p}.layers"));
        if n == 0 {
            return Err(format!("The model file has no layers at {p}."));
        }
        if !w.has(&format!("{p}.layers.0.0.to_gates.weight")) {
            return Err("This model uses a kind of attention AudiForm 2 doesn't run yet.".into());
        }
        if matches!(d, Device::Cpu) {
            let cpu = crate::cpu_transformer::CpuTransformer::load(w, p, heads, dim_head)?;
            return Ok(Transformer { layers: Vec::new(), norm: None, cpu: Some(cpu) });
        }
        let mut layers = Vec::with_capacity(n);
        for i in 0..n {
            let lp = format!("{p}.layers.{i}");
            if !w.has(&format!("{lp}.0.to_gates.weight")) {
                return Err("This model uses a kind of attention AudiForm 2 doesn't run yet.".into());
            }
            layers.push((Attn::load(w, &format!("{lp}.0"), heads, dim_head, d)?, Ff::load(w, &format!("{lp}.1"), d)?));
        }
        let nk = format!("{p}.norm.gamma");
        let norm = if w.has(&nk) { Some(w.t1(&nk, d)?) } else { None };
        Ok(Transformer { layers, norm, cpu: None })
    }

    /// (B, N, dim), a group of sequences at a time.
    pub fn forward(&self, x: Tensor<3>) -> Tensor<3> {
        let [b, n, dim] = x.dims();
        if let Some(c) = &self.cpu {
            let mut v = x.into_vec();
            c.forward(&mut v, n);
            return Tensor::from_vec(v, [b, n, dim], &Device::Cpu);
        }
        let dev = x.device();
        let turns: Vec<Turn> = self.layers.iter().map(|(a, _)| a.turn(n, &dev)).collect();
        let run = |s: usize, g: usize| {
            let mut y = x.clone().narrow(0, s, g);
            for ((a, f), turn) in self.layers.iter().zip(&turns) {
                y = a.forward(y.clone(), turn) + y;
                y = f.forward(y.clone()) + y;
                // As after the attention: keeps the card from slowing down.
                if attn_wait() {
                    y.wait_done();
                }
            }
            if let Some(nm) = &self.norm {
                y = rms(y, nm);
            }
            y
        };
        let mut outs = if x.on_cpu() {
            // On the processor candle does most element-wise work on one
            // core, so groups of sequences go side by side, small enough
            // that all in flight hold about one card step's scores.
            use rayon::prelude::*;
            let threads = rayon::current_num_threads().max(1);
            let heads = self.layers.first().map(|(a, _)| a.heads).unwrap_or(8);
            let per = (SCORE_BUDGET / threads / (heads * n * n).max(1)).clamp(1, b.div_ceil(threads).max(1));
            let starts: Vec<usize> = (0..b).step_by(per).collect();
            starts.into_par_iter().map(|s| run(s, per.min(b - s))).collect::<Vec<_>>()
        } else {
            let per = (TOKEN_BUDGET / n.max(1)).clamp(1, b);
            (0..b).step_by(per).map(|s| run(s, per.min(b - s))).collect()
        };
        if outs.len() == 1 { outs.pop().unwrap() } else { Tensor::cat(outs, 0) }
    }
}

/// A time transformer then a band transformer over (T, F, dim).
pub(crate) fn axial(time: &Transformer, freq: &Transformer, x: Tensor<3>) -> Tensor<3> {
    let x = time.forward(x.swap_dims(0, 1)).swap_dims(0, 1);
    freq.forward(x)
}

/// Per-band linear layers of one shape, as one batched product: weights
/// (G, in, out), bias (G, 1, out).
pub(crate) struct Grouped {
    pub w: Tensor<3>,
    pub b: Option<Tensor<3>>,
}

impl Grouped {
    /// From the layers `names` (each `<name>.weight` (out, in)).
    pub fn load(w: &W, names: &[String], d: &Device) -> R<Grouped> {
        let mut ws = Vec::new();
        let mut bs = Vec::new();
        let (mut n, mut k) = (0, 0);
        for nm in names {
            let a = w.arr(&format!("{nm}.weight"))?;
            n = a.shape[0];
            k = a.data.len() / n;
            ws.push(Tensor::<2>::from_vec(a.data.clone(), [n, k], d).transpose());
            let bn = format!("{nm}.bias");
            if w.has(&bn) {
                bs.push(w.t1(&bn, d)?.reshape([1, n]));
            }
        }
        let g = names.len();
        let wt = Tensor::stack::<3>(ws, 0).reshape([g, k, n]);
        let b = if bs.len() == g { Some(Tensor::stack::<3>(bs, 0)) } else { None };
        Ok(Grouped { w: if w.1 { wt.to_half() } else { wt }, b })
    }
    /// (G, T, in) to (G, T, out).
    pub fn run(&self, x: Tensor<3>) -> Tensor<3> {
        let y = x.matmul_weights(&self.w);
        match &self.b {
            Some(b) => y + b.clone(),
            None => y,
        }
    }
}

/// Bands with the same input width, worked together.
pub(crate) struct Group {
    pub bands: Vec<usize>,
    pub width: usize,
}

pub(crate) fn groups(widths: &[usize]) -> Vec<Group> {
    let mut gs: Vec<Group> = Vec::new();
    for (i, &wd) in widths.iter().enumerate() {
        match gs.iter_mut().find(|g| g.width == wd) {
            Some(g) => g.bands.push(i),
            None => gs.push(Group { bands: vec![i], width: wd }),
        }
    }
    gs
}

/// Picks rows `idx` of axis 0.
pub(crate) fn pick(x: &Tensor<3>, idx: &[usize]) -> Tensor<3> {
    // Runs of consecutive bands as one narrow each.
    let mut parts = Vec::new();
    let mut i = 0;
    while i < idx.len() {
        let mut j = i + 1;
        while j < idx.len() && idx[j] == idx[j - 1] + 1 {
            j += 1;
        }
        parts.push(x.clone().narrow(0, idx[i], j - i));
        i = j;
    }
    if parts.len() == 1 { parts.pop().unwrap() } else { Tensor::cat(parts, 0) }
}

/// The band split: each band's spectrum slice, RMS-normalised, to `dim`.
struct BandSplit {
    groups: Vec<Group>,
    norms: Vec<Tensor<3>>, // per group (G, 1, width)
    lins: Vec<Grouped>,
    /// Each band's first feature within the (T, features) input.
    starts: Vec<usize>,
}

impl BandSplit {
    fn load(w: &W, widths: &[usize], d: &Device) -> R<BandSplit> {
        let groups = groups(widths);
        let mut norms = Vec::new();
        let mut lins = Vec::new();
        for g in &groups {
            let gam: Vec<Tensor<2>> = g
                .bands
                .iter()
                .map(|b| w.t1(&format!("band_split.to_features.{b}.0.gamma"), d).map(|t| t.reshape([1, g.width])))
                .collect::<R<_>>()?;
            norms.push(Tensor::stack::<3>(gam, 0));
            let names: Vec<String> = g.bands.iter().map(|b| format!("band_split.to_features.{b}.1")).collect();
            lins.push(Grouped::load(w, &names, d)?);
        }
        let mut starts = Vec::with_capacity(widths.len());
        let mut s = 0;
        for &wd in widths {
            starts.push(s);
            s += wd;
        }
        Ok(BandSplit { groups, norms, lins, starts })
    }

    /// (T, features) to (T, bands, dim).
    fn forward(&self, x: Tensor<2>, bands: usize) -> Tensor<3> {
        let t = x.dims()[0];
        let mut per_band: Vec<Option<Tensor<3>>> = vec![None; bands];
        for ((g, nm), lin) in self.groups.iter().zip(&self.norms).zip(&self.lins) {
            let parts: Vec<Tensor<3>> =
                g.bands.iter().map(|&b| x.clone().narrow(1, self.starts[b], g.width).unsqueeze::<3>()).collect();
            let xs = Tensor::cat(parts, 0); // G, T, width
            let n = xs.clone().powi_scalar(2).sum_dim(2).sqrt().clamp_min(1e-12);
            let xs = xs / n * (nm.clone() * (g.width as f32).sqrt());
            let y = lin.run(xs); // G, T, dim
            for (i, &b) in g.bands.iter().enumerate() {
                per_band[b] = Some(y.clone().narrow(0, i, 1));
            }
        }
        let dim = per_band[0].as_ref().map(|t| t.dims()[2]).unwrap_or(0);
        Tensor::cat(per_band.into_iter().map(|t| t.unwrap()).collect(), 0).reshape([bands, t, dim]).swap_dims(0, 1)
    }
}

/// The per-band MLP heads (Linear, Tanh, ..., Linear, then GLU): features
/// (bands, T, dim) to each band's mask slice, concatenated (T, Σ width).
pub(crate) struct Heads {
    first: Vec<Grouped>,
    rest: Vec<Vec<Grouped>>,
    groups: Vec<Group>,
    widths: Vec<usize>,
}

impl Heads {
    pub fn load(w: &W, p: &str, widths: &[usize], d: &Device) -> R<Heads> {
        let groups = groups(widths);
        let depth = (0..)
            .take_while(|i| w.has(&format!("{p}.to_freqs.0.0.{}.weight", 2 * i)))
            .count();
        if depth == 0 {
            return Err("The model file's mask estimator is of a kind AudiForm 2 doesn't know.".into());
        }
        let mut first = Vec::new();
        let mut rest = Vec::new();
        for g in &groups {
            let names = |l: usize| -> Vec<String> { g.bands.iter().map(|b| format!("{p}.to_freqs.{b}.0.{}", 2 * l)).collect() };
            first.push(Grouped::load(w, &names(0), d)?);
            rest.push((1..depth).map(|l| Grouped::load(w, &names(l), d)).collect::<R<Vec<_>>>()?);
        }
        Ok(Heads { first, rest, groups, widths: widths.to_vec() })
    }

    /// `x` (bands, T, dim).
    pub fn forward(&self, x: Tensor<3>) -> Tensor<2> {
        let t = x.dims()[1];
        let mut per_band: Vec<Option<Tensor<2>>> = vec![None; self.widths.len()];
        for ((g, first), rest) in self.groups.iter().zip(&self.first).zip(&self.rest) {
            let mut y = first.run(pick(&x, &g.bands));
            for l in rest {
                y = l.run(y.tanh());
            }
            // GLU over the last axis.
            let a = y.clone().narrow(2, 0, g.width);
            let gate = y.narrow(2, g.width, g.width);
            let y = a * sigmoid(gate);
            // Here too the card finishes before more is queued: with every
            // group's products queued at once it could drop into a state
            // where the heads took twenty times as long, for minutes.
            if attn_wait() {
                y.wait_done();
            }
            for (i, &b) in g.bands.iter().enumerate() {
                per_band[b] = Some(y.clone().narrow(0, i, 1).reshape([t, g.width]));
            }
        }
        Tensor::cat(per_band.into_iter().map(|t| t.unwrap()).collect(), 1)
    }
}

/// What the network does after the trunk, per stem.
enum Mask {
    Plain(Heads),
    /// Four axial blocks and a norm before the heads (unwa's Large).
    Large { blocks: Vec<(Transformer, Transformer)>, norm: Tensor<1>, heads: Heads },
    Fno(crate::fno::FnoHeads),
    HyperAce { heads: Heads, segm: crate::hyperace::Segm },
}

impl Mask {
    /// `x` (T, bands, dim) to the stem's mask (T, Σ width).
    fn forward(&self, x: Tensor<3>) -> Tensor<2> {
        match self {
            Mask::Plain(h) => h.forward(x.swap_dims(0, 1)),
            Mask::Large { blocks, norm, heads } => {
                let mut y = x;
                for (tt, ft) in blocks {
                    y = axial(tt, ft, y);
                }
                heads.forward(rms(y, norm).swap_dims(0, 1))
            }
            Mask::Fno(f) => f.forward(x.swap_dims(0, 1)),
            Mask::HyperAce { heads, segm } => {
                let m = heads.forward(x.clone().swap_dims(0, 1));
                m + segm.forward(x)
            }
        }
    }
}

/// How the spectrum is cut into bands.
enum Bands {
    /// Band-split: consecutive runs of bins.
    Split,
    /// Mel-band: overlapping mel bands; each bin's mask is the average of
    /// the bands that hold it.
    Mel { bins: Vec<Vec<usize>>, count: Vec<f32> },
}

pub struct Roformer {
    /// One channel in (the mix's middle), its two stems the left and the
    /// right of one stereo result.
    mono_in: bool,
    device: Device,
    gpu: bool,
    n_fft: usize,
    hop: usize,
    win: usize,
    normalized: bool,
    zero_dc: bool,
    pub rate: u32,
    pub chunk: usize,
    pub overlap: usize,
    bands: Bands,
    widths: Vec<usize>,
    split: BandSplit,
    layers: Vec<(Transformer, Transformer)>,
    final_norm: Option<Tensor<1>>,
    masks: Vec<Mask>,
    /// Also give the mix less the first stem (the "rest").
    pub with_rest: bool,
}

fn spec_usize(spec: &Value, key: &str, default: usize) -> usize {
    spec[key].as_u64().map(|v| v as usize).unwrap_or(default)
}

/// The mel bands of a Mel-Band RoFormer: for each band, the bins its
/// librosa (Slaney) mel filter touches, the first and last bin forced in
/// as the original does.
pub fn mel_bands(rate: u32, n_fft: usize, n: usize) -> Vec<Vec<usize>> {
    let fb = crate::mel::filterbank(rate as f64, n_fft, n, 0.0, rate as f64 / 2.0);
    let last = n_fft / 2;
    fb.iter()
        .enumerate()
        .map(|(b, row)| {
            (0..=last)
                .filter(|&f| row[f] > 0.0 || (b == 0 && f == 0) || (b == n - 1 && f == last))
                .collect()
        })
        .collect()
}

impl Roformer {
    /// Loads `path` as described by `spec` (the model list's settings:
    /// `arch` "bs-roformer" or "mel-roformer", the STFT, chunking and
    /// bands), on the graphics card if `gpu` and one can be used.
    pub fn load(path: &Path, spec: &Value, gpu: bool) -> R<Roformer> {
        let gpu = gpu && crate::gpu::available();
        let device = if gpu { Device::Card(crate::gpu::device()) } else { Device::Cpu };
        // Building the attention kernel takes the driver a few seconds the
        // first time: done while the file is read.
        if let (Device::Card(d), true) = (&device, crate::flash::flash_on()) {
            let (d, dh) = (d.clone(), spec_usize(spec, "dim_head", 64));
            std::thread::spawn(move || crate::flash::prepare(&d, dh));
        }
        let w = W(crate::pth::read(path)?, half(spec));
        Self::from_weights(w, spec, device, gpu)
    }

    pub(crate) fn from_weights(w: W, spec: &Value, device: Device, gpu: bool) -> R<Roformer> {
        if spec["mid_side"].as_bool() == Some(true) {
            return Err("This model works on the middle and side, which AudiForm 2 doesn't run yet.".into());
        }
        let d = &device;
        let mel = spec["arch"].as_str() == Some("mel-roformer");
        let n_fft = spec_usize(spec, "n_fft", 2048);
        let hop = spec_usize(spec, "hop", 441);
        let win = spec_usize(spec, "win", n_fft);
        let rate = spec_usize(spec, "sample_rate", 44_100) as u32;
        let heads = spec_usize(spec, "heads", 8);
        let dim_head = spec_usize(spec, "dim_head", 64);
        let bins = n_fft / 2 + 1;
        // A model that makes a stereo pair out of one channel hears one side.
        let mono_in = spec["mono_in"].as_bool().unwrap_or(false);
        let stereo = if mono_in { 1 } else { 2 };
        let (bands, widths) = if mel {
            let n = spec_usize(spec, "num_bands", 60);
            let b = mel_bands(rate, n_fft, n);
            let mut count = vec![0.0f32; bins];
            for band in &b {
                for &f in band {
                    count[f] += 1.0;
                }
            }
            let widths: Vec<usize> = b.iter().map(|v| v.len() * 2 * stereo).collect();
            (Bands::Mel { bins: b, count }, widths)
        } else {
            let fpb: Vec<usize> = spec["freqs_per_bands"]
                .as_array()
                .ok_or("The model list gives no bands for this model.")?
                .iter()
                .map(|v| v.as_u64().unwrap_or(0) as usize)
                .collect();
            if fpb.iter().sum::<usize>() != bins {
                return Err("The model's bands don't cover its spectrum.".into());
            }
            let widths: Vec<usize> = fpb.iter().map(|f| f * 2 * stereo).collect();
            (Bands::Split, widths)
        };
        for (b, &wd) in widths.iter().enumerate() {
            let a = w.arr(&format!("band_split.to_features.{b}.0.gamma"))?;
            if a.len() != wd {
                return Err("The model file's bands don't match the model list's.".into());
            }
        }
        let split = BandSplit::load(&w, &widths, d)?;
        let depth = w.count("layers");
        let mut layers = Vec::with_capacity(depth);
        for i in 0..depth {
            if w.has(&format!("layers.{i}.2.layers.0.0.to_qkv.weight")) {
                return Err("This model has linear-attention layers, which AudiForm 2 doesn't run yet.".into());
            }
            layers.push((
                Transformer::load(&w, &format!("layers.{i}.0"), heads, dim_head, d)?,
                Transformer::load(&w, &format!("layers.{i}.1"), heads, dim_head, d)?,
            ));
        }
        let final_norm = if w.has("final_norm.gamma") { Some(w.t1("final_norm.gamma", d)?) } else { None };
        let stems = w.count("mask_estimators");
        // Only the stems asked for: the network up to here is the same for
        // all of them, each has a mask estimator of its own.
        let wanted: Vec<usize> = match spec["keep"].as_array() {
            Some(k) => {
                let k: Vec<usize> = k.iter().filter_map(|v| v.as_u64()).map(|v| v as usize).collect();
                if k.is_empty() || k.iter().any(|&s| s >= stems) {
                    return Err("The model doesn't have the stems asked for.".into());
                }
                k
            }
            None => (0..stems).collect(),
        };
        let mut masks = Vec::with_capacity(wanted.len());
        for s in wanted {
            let p = format!("mask_estimators.{s}");
            let m = if w.has(&format!("{p}.to_freqs.0.0.fno_blocks.convs.0.bias")) {
                Mask::Fno(crate::fno::FnoHeads::load(&w, &p, &widths, d)?)
            } else if w.0.keys().any(|k| k.starts_with(&format!("{p}.segm."))) {
                if !w.0.keys().any(|k| k.starts_with(&format!("{p}.segm.")) && k.contains(".out_conv.")) {
                    return Err("This is the first HyperACE model, which AudiForm 2 doesn't run yet (v2 only).".into());
                }
                Mask::HyperAce {
                    heads: Heads::load(&w, &p, &widths, d)?,
                    segm: crate::hyperace::Segm::load(&w, &format!("{p}.segm"), widths.len(), bins, d)?,
                }
            } else if w.has(&format!("{p}.norm.gamma")) && w.has(&format!("{p}.layers.0.0.layers.0.0.to_qkv.weight")) {
                let n = w.count(&format!("{p}.layers"));
                let mut blocks = Vec::with_capacity(n);
                for i in 0..n {
                    blocks.push((
                        Transformer::load(&w, &format!("{p}.layers.{i}.0"), 8, 64, d)?,
                        Transformer::load(&w, &format!("{p}.layers.{i}.1"), 8, 64, d)?,
                    ));
                }
                Mask::Large { blocks, norm: w.t1(&format!("{p}.norm.gamma"), d)?, heads: Heads::load(&w, &p, &widths, d)? }
            } else {
                Mask::Plain(Heads::load(&w, &p, &widths, d)?)
            };
            masks.push(m);
        }
        if masks.is_empty() {
            return Err("The model file has no mask estimator.".into());
        }
        if mono_in && masks.len() != 2 {
            return Err("The model has no left and right to make.".into());
        }
        Ok(Roformer {
            device,
            mono_in,
            gpu,
            n_fft,
            hop,
            win,
            normalized: spec["stft_normalized"].as_bool().unwrap_or(false),
            zero_dc: spec["zero_dc"].as_bool().unwrap_or(false),
            rate,
            chunk: spec_usize(spec, "chunk_size", 352_800),
            overlap: spec_usize(spec, "num_overlap", 2).max(1),
            bands,
            widths,
            split,
            layers,
            final_norm,
            masks,
            // The model list says when the second stem is the mix less the
            // first (a model with one mask estimator and two stems).
            with_rest: spec["rest"].as_bool().unwrap_or(false),
        })
    }

    pub fn on_gpu(&self) -> bool {
        self.gpu
    }

    pub fn stems(&self) -> usize {
        if self.mono_in {
            return 1;
        }
        self.masks.len() + self.with_rest as usize
    }

    /// How many channels the network hears.
    fn sides(&self) -> usize {
        if self.mono_in { 1 } else { 2 }
    }

    /// The band-split input for spectra `s` (left, right): (T, Σ width).
    fn features(&self, s: &[Spec]) -> Vec<f32> {
        let t = s[0].frames;
        let scale = if self.normalized { 1.0 / (self.n_fft as f32).sqrt() } else { 1.0 };
        let total: usize = self.widths.iter().sum();
        let mut v = vec![0.0f32; t * total];
        let bins_of = |out: &mut [f32], fr: usize, list: &mut dyn Iterator<Item = usize>| {
            let mut j = 0;
            for f in list {
                for side in s {
                    let c = side.data[fr * side.bins + f];
                    out[j] = c.re * scale;
                    out[j + 1] = c.im * scale;
                    j += 2;
                }
            }
        };
        use rayon::prelude::*;
        v.par_chunks_mut(total).enumerate().for_each(|(fr, row)| match &self.bands {
            Bands::Split => bins_of(row, fr, &mut (0..s[0].bins)),
            Bands::Mel { bins, .. } => {
                let mut off = 0;
                for b in bins {
                    let w = b.len() * 2 * s.len();
                    bins_of(&mut row[off..off + w], fr, &mut b.iter().copied());
                    off += w;
                }
            }
        });
        v
    }

    /// The network on one chunk's spectra: each stem's mask as complex
    /// numbers per (frame, bin, side).
    fn masks(&self, s: &[Spec]) -> Vec<Vec<f32>> {
        let t = s[0].frames;
        let total: usize = self.widths.iter().sum();
        let d = &self.device;
        let prof = std::env::var_os("AF2_PROFILE").is_some();
        let clock = std::time::Instant::now();
        let lap = |name: &str, x: &Tensor<3>| {
            if prof {
                let _ = x.clone().narrow(0, 0, 1).into_vec();
                eprintln!("  {name}: {:?}", clock.elapsed());
            }
        };
        let x = Tensor::<2>::from_vec(self.features(s), [t, total], d);
        let mut x = self.split.forward(x, self.widths.len());
        lap("band split", &x);
        for (i, (tt, ft)) in self.layers.iter().enumerate() {
            let y = tt.forward(x.swap_dims(0, 1)).swap_dims(0, 1);
            lap(&format!("layer {i} time"), &y);
            x = ft.forward(y);
            lap(&format!("layer {i} bands"), &x);
        }
        if let Some(n) = &self.final_norm {
            x = rms(x, n);
        }
        self.masks
            .iter()
            .map(|m| {
                let y = m.forward(x.clone());
                y.into_vec()
            })
            .collect()
    }

    /// One chunk (left, right) to each stem's (left, right).
    pub fn chunk(&self, l: &[f32], r: &[f32]) -> R<Vec<[Vec<f32>; 2]>> {
        let stft = Stft::new(self.n_fft, self.hop, self.win);
        let specs = if self.mono_in {
            let mid: Vec<f32> = l.iter().zip(r).map(|(a, b)| 0.5 * (a + b)).collect();
            vec![stft.forward(&mid)]
        } else {
            let (a, b) = rayon::join(|| stft.forward(l), || stft.forward(r));
            vec![a, b]
        };
        let sides = self.sides();
        let (t, bins) = (specs[0].frames, specs[0].bins);
        let prof = std::env::var_os("AF2_PROFILE").is_some();
        let clock = std::time::Instant::now();
        let masks = self.masks(&specs);
        if prof {
            eprintln!("  masks (network + heads): {:?}", clock.elapsed());
        }
        let total: usize = self.widths.iter().sum();
        use rayon::prelude::*;
        // One stem's mask on the spectra and back to sound; the stems (and
        // each one's sides) side by side.
        let stem = |m: &Vec<f32>| -> R<Vec<Vec<f32>>> {
            if m.len() != t * total {
                return Err("The network's output was cut short (out of the graphics card's memory?).".into());
            }
            // Each bin and side's complex mask.
            let mut cm = vec![Complex32::new(0.0, 0.0); t * bins * sides];
            match &self.bands {
                Bands::Split => {
                    for fr in 0..t {
                        for f in 0..bins {
                            for sd in 0..sides {
                                let k = fr * total + (f * sides + sd) * 2;
                                cm[(fr * bins + f) * sides + sd] = Complex32::new(m[k], m[k + 1]);
                            }
                        }
                    }
                }
                Bands::Mel { bins: bl, count } => {
                    for fr in 0..t {
                        let mut k = fr * total;
                        for band in bl {
                            for &f in band {
                                for sd in 0..sides {
                                    cm[(fr * bins + f) * sides + sd] += Complex32::new(m[k], m[k + 1]);
                                    k += 2;
                                }
                            }
                        }
                        for f in 0..bins {
                            for sd in 0..sides {
                                cm[(fr * bins + f) * sides + sd] /= count[f].max(1e-8);
                            }
                        }
                    }
                }
            }
            let sound: Vec<Vec<f32>> = (0..sides)
                .into_par_iter()
                .map(|sd| {
                    let mut data: Vec<Complex32> =
                        (0..t * bins).map(|i| specs[sd].data[i] * cm[i * sides + sd]).collect();
                    if self.zero_dc {
                        for fr in 0..t {
                            data[fr * bins] = Complex32::new(0.0, 0.0);
                        }
                    }
                    stft.inverse(&Spec { frames: t, bins, data })
                })
                .collect();
            Ok(sound)
        };
        let made = masks.par_iter().map(stem).collect::<R<Vec<_>>>()?;
        // Pairs: each stem's two sides, or a mono model's left and right.
        let mut flat = made.into_iter().flatten();
        let mut out = Vec::with_capacity(self.stems());
        while let (Some(a), Some(b)) = (flat.next(), flat.next()) {
            out.push([a, b]);
        }
        if prof {
            eprintln!("  chunk total: {:?}", clock.elapsed());
        }
        if self.with_rest {
            let n = out[0][0].len();
            let rest = [
                (0..n).map(|i| l.get(i).copied().unwrap_or(0.0) - out[0][0][i]).collect(),
                (0..n).map(|i| r.get(i).copied().unwrap_or(0.0) - out[0][1][i]).collect(),
            ];
            out.push(rest);
        }
        Ok(out)
    }

    /// A whole recording, in overlapping chunks cross-faded as the
    /// training code's inference does.
    pub fn run(&self, l: &[f32], r: &[f32], progress: &dyn Fn(f32) -> bool) -> R<Vec<[Vec<f32>; 2]>> {
        if self.mono_in {
            let pair = |x: &[f32]| self.chunk(x, x).map(|mut v| v.swap_remove(0));
            return crate::mono_stereo::run(l, r, self.chunk, self.overlap, &pair, progress);
        }
        crate::demix::demix(l, r, self.chunk, self.overlap, self.stems(), &|a, b| self.chunk(a, b), progress)
    }
}

/// Weights read once for the fixture tests.
#[cfg(test)]
pub(crate) fn load_on(path: &Path, spec: &Value, gpu: bool) -> R<Roformer> {
    let device = if gpu { Device::Card(crate::gpu::device()) } else { Device::Cpu };
    Roformer::from_weights(W(crate::pth::read(path)?, half(spec)), spec, device, gpu)
}

#[cfg(test)]
pub(crate) fn features_for_test(m: &Roformer, l: &[f32], r: &[f32]) -> Vec<f32> {
    let stft = Stft::new(m.n_fft, m.hop, m.win);
    m.features(&spectra_for_test(m, &stft, l, r))
}

/// The HyperACE branch alone on the given trunk output (T, bands, dim).
#[cfg(test)]
pub(crate) fn segm_for_test(m: &Roformer, trunk: Vec<f32>, t: usize, bands: usize, dim: usize) -> Option<Vec<f32>> {
    let x = Tensor::<3>::from_vec(trunk, [t, bands, dim], &m.device);
    match &m.masks[0] {
        Mask::HyperAce { segm, .. } => {
            if let Some(p) = std::env::var_os("AF2_SEGM_STAGES") {
                let f = candle_core::safetensors::load(p, &candle_core::Device::Cpu).unwrap();
                let mut rec = |name: &str, t: &Tensor<3>| {
                    if let Some(r) = f.get(name) {
                        let r: Vec<f32> = r.flatten_all().unwrap().to_vec1().unwrap();
                        let a: Vec<f32> = t.clone().into_vec();
                        if a.len() != r.len() {
                            eprintln!("  {name}: size {} vs {}", a.len(), r.len());
                            return;
                        }
                        let e: f64 = a.iter().zip(&r).map(|(p, q)| ((p - q) as f64).powi(2)).sum();
                        let s: f64 = r.iter().map(|q| (*q as f64).powi(2)).sum();
                        eprintln!("  {name}: {:.1} dB", 10.0 * (e / s.max(1e-30)).log10());
                    }
                };
                Some(segm.traced(x, &mut rec).into_vec())
            } else {
                Some(segm.forward(x).into_vec())
            }
        }
        _ => None,
    }
}

#[cfg(test)]
pub(crate) fn mask_for_test(m: &Roformer, l: &[f32], r: &[f32]) -> Vec<f32> {
    let stft = Stft::new(m.n_fft, m.hop, m.win);
    m.masks(&spectra_for_test(m, &stft, l, r)).swap_remove(0)
}

/// What the network hears of `l` and `r`: both, or a mono model's middle.
#[cfg(test)]
fn spectra_for_test(m: &Roformer, stft: &Stft, l: &[f32], r: &[f32]) -> Vec<Spec> {
    if m.mono_in {
        let mid: Vec<f32> = l.iter().zip(r).map(|(a, b)| 0.5 * (a + b)).collect();
        return vec![stft.forward(&mid)];
    }
    vec![stft.forward(l), stft.forward(r)]
}
