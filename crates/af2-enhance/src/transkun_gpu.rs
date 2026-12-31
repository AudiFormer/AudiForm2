// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Transkun's network on the graphics card (see `transkun.rs`), in full
//! precision.
//!
//! The transformer's rows stay where they are from first layer to last,
//! (segments, times, rows, dim): the attention kernel steps through memory
//! along frequency or along time, so nothing is turned round in between.
//! The search for the best notes also runs on the card, a group of threads
//! to a track: the scores it reads (a gigabyte for every six segments) never
//! leave it.

use burn::tensor::module::conv2d;
use burn::tensor::ops::{ConvOptions, PadMode};
use burn::tensor::{activation::gelu, Device, Int, Tensor, TensorData};
use burn_backend::cubecl::dtype_to_storage_type;
use burn_cubecl::{tensor::CubeTensor, Cube};
use cubecl::prelude::{CubeCount, CubeDim};

use crate::roformer::R;
use crate::transkun::{Lin, Path1, Weights, DIM, DIM_HEAD, FRAMES, HEADS, MELS, PF, PT, ROWS, TRACKS, UP, WINS};

mod k {
    use cubecl::prelude::*;

    /// Each row of `x` (rows, w) over its root mean square; one group a row.
    #[cube(launch)]
    pub fn norm_kernel<F: Float>(x: &Tensor<F>, out: &mut Tensor<F>, w: u32, #[comptime] threads: usize, #[define(F)] _dtype: ElemType) {
        let w = w as usize;
        let base = (CUBE_POS_Y * CUBE_COUNT_X + CUBE_POS_X) as usize * w;
        if base < x.len() {
            let me = UNIT_POS_X as usize;
            let mut parts = Shared::<[f32]>::new_slice(threads);
            let mut s = f32::new(0.0_f32);
            let mut i = me;
            while i < w {
                let v = f32::cast_from(x[base + i]);
                s += v * v;
                i += threads;
            }
            parts[me] = s;
            sync_cube();
            let mut total = f32::new(0.0_f32);
            #[unroll]
            for t in 0..threads {
                total += parts[t];
            }
            let inv = f32::new(1.0_f32) / f32::sqrt(total / f32::cast_from(w as u32) + f32::new(1e-6_f32));
            let mut i = me;
            while i < w {
                out[base + i] = F::cast_from(f32::cast_from(x[base + i]) * inv);
                i += threads;
            }
        }
    }

    /// `x` + (`y` + `bias`) · `scale`, the last two along the last axis.
    #[cube(launch)]
    pub fn add_kernel<F: Float>(
        x: &Tensor<F>,
        y: &Tensor<F>,
        bias: &Tensor<F>,
        scale: &Tensor<F>,
        out: &mut Tensor<F>,
        cols: u32,
        #[define(F)] _dtype: ElemType,
    ) {
        let col = CUBE_POS_X * CUBE_DIM_X + UNIT_POS_X;
        let at = (CUBE_POS_Y * cols + col) as usize;
        let c = col as usize;
        out[at] = x[at] + (y[at] + bias[c]) * scale[c];
    }

    /// `softmax(q·kᵀ · scale) · v` for queries `q` (.., heads · dh) and keys
    /// and values side by side in `kv` (.., 2 · heads · dh). Sequence `s`
    /// starts at token (s / m) · big + s % m and its tokens are `step`
    /// apart. The first `skip` tokens are only listened to: `q` and `out`
    /// are without them.
    #[cube(launch)]
    pub fn attention_kernel<F: Float>(
        q: &Tensor<F>,
        kv: &Tensor<F>,
        out: &mut Tensor<F>,
        n: u32,
        skip: u32,
        m: u32,
        big: u32,
        big_out: u32,
        step: u32,
        scale: f32,
        #[comptime] heads: usize,
        #[comptime] dh: usize,
        #[comptime] tile: usize,
        #[comptime] few: usize,
        #[define(F)] _dtype: ElemType,
    ) {
        let head = CUBE_POS_Y as usize * dh;
        let s = CUBE_POS_Z;
        let row = CUBE_POS_X * CUBE_DIM_X + UNIT_POS_X;
        let wide = 2 * heads * dh;
        let nn = n as usize;
        let step = step as usize;
        let base = (s / m * big + s % m) as usize;
        let mut r = row as usize;
        if row + skip >= n {
            r = 0;
        }
        let to = ((s / m * big_out + s % m) as usize + r * step) * heads * dh + head;
        let mut qr = Array::<f32>::new(dh);
        let mut o = Array::<f32>::new(dh);
        #[unroll]
        for d in 0..dh {
            qr[d] = f32::cast_from(q[to + d]) * scale;
            o[d] = f32::new(0.0_f32);
        }
        let mut ks = Shared::<[f32]>::new_slice(tile * dh);
        let mut vs = Shared::<[f32]>::new_slice(tile * dh);
        let mut sc = Array::<f32>::new(few);
        let mut top = f32::new(-3.0e38_f32);
        let mut l = f32::new(0.0_f32);
        let mut t0 = 0usize;
        while t0 < nn {
            let mut i = UNIT_POS_X as usize;
            while i < tile * dh {
                let t = t0 + i / dh;
                if t < nn {
                    let at = (base + t * step) * wide + head + i % dh;
                    ks[i] = f32::cast_from(kv[at]);
                    vs[i] = f32::cast_from(kv[at + heads * dh]);
                } else {
                    ks[i] = f32::new(0.0_f32);
                    vs[i] = f32::new(0.0_f32);
                }
                i += CUBE_DIM_X as usize;
            }
            sync_cube();
            let mut g = 0usize;
            while g < tile {
                let mut tm = top;
                #[unroll]
                for j in 0..few {
                    let mut acc = f32::new(0.0_f32);
                    #[unroll]
                    for d in 0..dh {
                        acc += qr[d] * ks[(g + j) * dh + d];
                    }
                    if t0 + g + j >= nn {
                        acc = f32::new(-3.0e38_f32);
                    }
                    sc[j] = acc;
                    tm = f32::max(tm, acc);
                }
                let corr = f32::exp(top - tm);
                l *= corr;
                #[unroll]
                for d in 0..dh {
                    o[d] *= corr;
                }
                #[unroll]
                for j in 0..few {
                    let p = f32::exp(sc[j] - tm);
                    l += p;
                    #[unroll]
                    for d in 0..dh {
                        o[d] += p * vs[(g + j) * dh + d];
                    }
                }
                top = tm;
                g += few;
            }
            sync_cube();
            t0 += tile;
        }
        if row + skip < n {
            let inv = f32::new(1.0_f32) / l;
            #[unroll]
            for d in 0..dh {
                out[to + d] = F::cast_from(o[d] * inv);
            }
        }
    }

    /// The best set of notes from each frame to the end, a group a track.
    /// `s` (tracks, n, n) scores a note from the row's frame to the
    /// column's, over its length and times `scale`; `one` (tracks, n) a
    /// single frame's. `out` (tracks, n): the length of the note that
    /// starts at each frame, 0 for none.
    #[cube(launch)]
    pub fn path_kernel<F: Float>(
        s: &Tensor<F>,
        one: &Tensor<F>,
        out: &mut Tensor<F>,
        n: u32,
        scale: f32,
        #[comptime] frames: usize,
        #[comptime] threads: usize,
        #[define(F)] _dtype: ElemType,
    ) {
        let n = n as usize;
        let track = CUBE_POS_X as usize;
        let me = UNIT_POS_X as usize;
        let mut q = Shared::<[f32]>::new_slice(frames);
        let mut best = Shared::<[f32]>::new_slice(threads);
        let mut at = Shared::<[u32]>::new_slice(threads);
        if me == 0 {
            q[n - 1] = f32::max(f32::cast_from(one[track * n + n - 1]), f32::new(0.0_f32));
            out[track * n + n - 1] = F::cast_from(f32::new(0.0_f32));
        }
        sync_cube();
        let mut j = n - 1;
        while j > 0 {
            j -= 1;
            let row = (track * n + j) * n;
            let mut b = f32::new(-3.0e38_f32);
            let mut a = 0u32;
            let mut e = j + 1 + me;
            while e < n {
                let len = (e - j) as u32;
                let v = q[e] + f32::cast_from(s[row + e]) * scale * f32::cast_from(len);
                if v > b {
                    b = v;
                    a = len;
                }
                e += threads;
            }
            best[me] = b;
            at[me] = a;
            sync_cube();
            if me == 0 {
                let mut b = q[j + 1];
                let mut a = 0u32;
                for i in 0..threads {
                    let v = best[i];
                    // Of equal ones the shortest, as reading in order gives.
                    if v > b || (v == b && a > 0 && at[i] < a) {
                        b = v;
                        a = at[i];
                    }
                }
                out[track * n + j] = F::cast_from(a);
                q[j] = b + f32::max(f32::cast_from(one[track * n + j]), f32::new(0.0_f32));
            }
            sync_cube();
        }
    }
}

fn prim<const N: usize>(t: &Tensor<N>) -> CubeTensor {
    let t = t.clone().try_into_primitive::<Cube>().expect("a tensor on the card");
    burn_cubecl::kernel::into_contiguous(t)
}

fn like(x: &CubeTensor, shape: impl Into<burn::tensor::Shape>) -> CubeTensor {
    burn_cubecl::ops::numeric::empty_device_dtype(x.client.clone(), x.device.clone(), shape.into(), x.dtype)
}

/// Threads in a group, for the kernels that go along a row of `DIM`.
const THREADS: usize = 64;

fn norm(x: &Tensor<2>) -> Tensor<2> {
    let [rows, w] = x.dims();
    let x = prim(x);
    let out = like(&x, [rows, w]);
    let client = x.client.clone();
    let dt = dtype_to_storage_type(x.dtype);
    let across = rows.min(32768) as u32;
    k::norm_kernel::launch(
        &client,
        CubeCount::Static(across, (rows as u32).div_ceil(across), 1),
        CubeDim::new_1d(THREADS as u32),
        x.into_tensor_arg(),
        out.clone().into_tensor_arg(),
        w as u32,
        THREADS,
        dt,
    );
    Tensor::from_primitive::<Cube>(out)
}

/// `x` + (`y` + `bias`) · `scale`.
fn add(x: &Tensor<2>, y: &Tensor<2>, bias: &Tensor<1>, scale: &Tensor<1>) -> Tensor<2> {
    let [rows, w] = x.dims();
    let (x, y, b, s) = (prim(x), prim(y), prim(bias), prim(scale));
    let out = like(&x, [rows, w]);
    let client = x.client.clone();
    let dt = dtype_to_storage_type(x.dtype);
    k::add_kernel::launch(
        &client,
        CubeCount::Static((w / THREADS) as u32, rows as u32, 1),
        CubeDim::new_1d(THREADS as u32),
        x.into_tensor_arg(),
        y.into_tensor_arg(),
        b.into_tensor_arg(),
        s.into_tensor_arg(),
        out.clone().into_tensor_arg(),
        w as u32,
        dt,
    );
    Tensor::from_primitive::<Cube>(out)
}

/// Where the sequences of one pass lie among the tokens (see the kernel).
#[derive(Clone, Copy)]
struct Along {
    seqs: usize,
    n: usize,
    skip: usize,
    m: usize,
    big: usize,
    step: usize,
}

impl Along {
    /// `rows` tokens for each of `times`.
    fn frequency(times: usize, rows: usize, skip: usize) -> Along {
        Along { seqs: times, n: rows, skip, m: 1, big: rows, step: 1 }
    }
    fn time(segments: usize, rows: usize) -> Along {
        Along { seqs: segments * rows, n: PT, skip: 0, m: rows, big: PT * rows, step: rows }
    }
}

fn attention(q: &Tensor<2>, kv: &Tensor<2>, a: Along) -> Tensor<2> {
    let (x, kv) = (prim(q), prim(kv));
    let rows = a.n - a.skip;
    let out = like(&x, [a.seqs * rows, DIM]);
    let client = x.client.clone();
    let dt = dtype_to_storage_type(x.dtype);
    let big_out = if a.m == 1 { rows } else { a.big };
    k::attention_kernel::launch(
        &client,
        CubeCount::Static(rows.div_ceil(THREADS) as u32, HEADS as u32, a.seqs as u32),
        CubeDim::new_1d(THREADS as u32),
        x.into_tensor_arg(),
        kv.into_tensor_arg(),
        out.clone().into_tensor_arg(),
        a.n as u32,
        a.skip as u32,
        a.m as u32,
        a.big as u32,
        big_out as u32,
        a.step as u32,
        (DIM_HEAD as f32).powf(-0.5),
        HEADS,
        DIM_HEAD,
        32,
        8,
        dt,
    );
    Tensor::from_primitive::<Cube>(out)
}

fn best_paths(s: &Tensor<3>, one: &Tensor<2>, scale: f32) -> Tensor<2> {
    let [tracks, n, _] = s.dims();
    let (s, one) = (prim(s), prim(one));
    let out = like(&one, [tracks, n]);
    let client = s.client.clone();
    let dt = dtype_to_storage_type(s.dtype);
    k::path_kernel::launch(
        &client,
        CubeCount::Static(tracks as u32, 1, 1),
        CubeDim::new_1d(THREADS as u32),
        s.into_tensor_arg(),
        one.into_tensor_arg(),
        out.clone().into_tensor_arg(),
        n as u32,
        scale,
        FRAMES,
        THREADS,
        dt,
    );
    Tensor::from_primitive::<Cube>(out)
}

fn t<const N: usize>(v: &[f32], shape: [usize; N], d: &Device) -> Tensor<N> {
    Tensor::from_data(TensorData::new(v.to_vec(), shape), d)
}

struct GLin {
    w: Tensor<2>,
    b: Tensor<1>,
}

impl GLin {
    fn new(l: &Lin, d: &Device) -> GLin {
        GLin { w: t(&l.w, [l.k, l.n], d), b: t(&l.b, [l.n], d) }
    }
}

struct GConv {
    w: Tensor<4>,
    b: Tensor<1>,
    stride: [usize; 2],
    norm: Option<(Tensor<4>, Tensor<4>)>,
}

struct GBlock {
    q: Tensor<2>,
    kv: Tensor<2>,
    out: GLin,
    scale: Tensor<1>,
    up: GLin,
    down: GLin,
    ff_scale: Tensor<1>,
}

impl GBlock {
    /// `x`, listening to `heard`.
    fn run(&self, x: Tensor<2>, heard: &Tensor<2>, a: Along) -> Tensor<2> {
        let kv = heard.clone().matmul(self.kv.clone());
        let o = attention(&norm(&x).matmul(self.q.clone()), &kv, a);
        let x = add(&x, &o.matmul(self.out.w.clone()), &self.out.b, &self.scale);
        let h = norm(&x).matmul(self.up.w.clone());
        let h = crate::steps::bias_gelu(&h, &self.up.b).unwrap_or_else(|| gelu(h + self.up.b.clone().unsqueeze()));
        add(&x, &h.matmul(self.down.w.clone()), &self.down.b, &self.ff_scale)
    }
}

pub(crate) struct GpuNet {
    d: Device,
    convs: Vec<GConv>,
    mel_places: Tensor<4>,
    patch_places: Tensor<4>,
    track_places: Tensor<4>,
    layers: Vec<[GBlock; 2]>,
    up: Tensor<2>,
    up_b: Tensor<1>,
    score: GLin,
}

/// Every frame's features for some segments, still on the card.
pub(crate) struct Features(Tensor<2>);

impl GpuNet {
    pub fn new(w: &Weights) -> GpuNet {
        let d = crate::gpu::device();
        let block = |b: &crate::transkun::Block| GBlock {
            q: t(&b.q, [DIM, DIM], &d),
            kv: t(&b.kv, [DIM, 2 * DIM], &d),
            out: GLin::new(&b.out, &d),
            scale: t(&b.scale, [DIM], &d),
            up: GLin::new(&b.up, &d),
            down: GLin::new(&b.down, &d),
            ff_scale: t(&b.ff_scale, [DIM], &d),
        };
        let c0 = w.convs[0].o;
        GpuNet {
            convs: w
                .convs
                .iter()
                .map(|c| GConv {
                    w: t(&c.w, [c.o, c.c, 3, 3], &d),
                    b: t(&c.b, [c.o], &d),
                    stride: c.stride,
                    norm: c.norm.as_ref().map(|(w, b)| (t(w, [1, c.o, 1, 1], &d), t(b, [1, c.o, 1, 1], &d))),
                })
                .collect(),
            mel_places: t(&w.mel_places, [1, 1, MELS, c0], &d).permute([0, 3, 1, 2]),
            patch_places: t(&w.patch_places, [1, PT, PF, DIM], &d),
            track_places: t(&w.track_places, [1, PT, TRACKS, DIM], &d),
            layers: w.layers.iter().map(|[f, t]| [block(f), block(t)]).collect(),
            up: t(&w.up, [DIM, UP * DIM], &d),
            up_b: t(&w.up_b, [DIM], &d),
            score: GLin::new(&w.score, &d),
            d,
        }
    }

    /// How many segments go through side by side.
    pub fn batch(&self) -> usize {
        2
    }

    /// Some segments' features (`Ears::hear`) to every track's best notes,
    /// segment after segment, and the frames' own features.
    pub fn run(&self, heard: Vec<Vec<f32>>) -> R<(Vec<Path1>, Features)> {
        let prof = std::env::var_os("AF2_PROFILE").is_some();
        let clock = std::time::Instant::now();
        let lap = |name: &str| {
            if prof {
                let _ = self.d.sync();
                eprintln!("  {name}: {:?}", clock.elapsed());
            }
        };
        let b = heard.len();
        let x = Tensor::<4>::from_data(TensorData::new(heard.concat(), [b, FRAMES, MELS, WINS]), &self.d);
        let mut x = x.permute([0, 3, 1, 2]);
        lap("sent");
        for (i, c) in self.convs.iter().enumerate() {
            if i == 1 {
                x = x.pad([(4, 3), (2, 1)], PadMode::Constant(0.0));
            }
            x = conv2d(x, c.w.clone(), Some(c.b.clone()), ConvOptions::new(c.stride, [1, 1], [1, 1], 1));
            if i == 0 {
                x = x + self.mel_places.clone();
            }
            if let Some((w, bias)) = &c.norm {
                let [b, o, h, wd] = x.dims();
                let g = x.reshape([b, 4, o / 4 * h * wd]);
                let g = g.clone() - g.mean_dim(2);
                let var = g.clone().powi_scalar(2).mean_dim(2);
                x = (g * (var + 1e-5).sqrt().recip()).reshape([b, o, h, wd]) * w.clone() + bias.clone();
            }
            if (1..4).contains(&i) {
                x = gelu(x);
            }
            lap(&format!("conv {i}"));
        }
        // The first time and the first row have no patch.
        let x = x.permute([0, 2, 3, 1]).pad([(1, 0), (1, 0), (0, 0)], PadMode::Constant(0.0));
        let x = x + self.patch_places.clone();
        let mut x = Tensor::cat(vec![x, self.track_places.clone().repeat_dim(0, b)], 2).reshape([b * PT * ROWS, DIM]);
        lap("rows");
        let last = self.layers.len() - 1;
        for (i, [f, t]) in self.layers.iter().enumerate() {
            // The last layer's patches are never looked at again.
            let skip = if i == last { PF } else { 0 };
            let rows = ROWS - skip;
            let kept = if skip > 0 {
                let k = x.clone().reshape([b * PT, ROWS, DIM]).narrow(1, skip, rows);
                k.reshape([b * PT * rows, DIM])
            } else {
                x.clone()
            };
            x = f.run(kept.clone(), &x, Along::frequency(b * PT, ROWS, skip));
            x = t.run(x, &kept, Along::time(b, rows));
            lap(&format!("layer {i}"));
        }
        let x = x.reshape([b, PT, TRACKS, DIM]).narrow(1, 1, PT - 1).swap_dims(1, 2);
        let x = x.reshape([b * TRACKS * (PT - 1), DIM]).matmul(self.up.clone());
        let x = x.reshape([b * TRACKS, (PT - 1) * UP, DIM]).narrow(1, 0, FRAMES);
        let ctx = (x + self.up_b.clone().unsqueeze()).reshape([b * TRACKS * FRAMES, DIM]);
        lap("frames");
        let sc = ctx.clone().matmul(self.score.w.clone()) + self.score.b.clone().unsqueeze();
        let sc = sc.reshape([b * TRACKS, FRAMES, 2 * DIM + 1]);
        let one = sc.clone().narrow(2, 2 * DIM, 1).reshape([b * TRACKS, FRAMES]);
        let s = sc.clone().narrow(2, DIM, DIM).matmul(sc.narrow(2, 0, DIM).swap_dims(1, 2));
        lap("scores");
        let len = best_paths(&s, &one, 1.0 / (DIM as f32).sqrt());
        let v = Tensor::cat(vec![len, one], 0).into_data().try_to_vec::<f32>().map_err(|e| format!("{e:?}"))?;
        lap("paths");
        let n = b * TRACKS * FRAMES;
        if v.len() != 2 * n || v.iter().any(|v| !v.is_finite()) {
            return Err("The network's output was cut short (out of the graphics card's memory?).".into());
        }
        let paths = v[..n]
            .chunks(FRAMES)
            .zip(v[n..].chunks(FRAMES))
            .map(|(l, o)| Path1 {
                len: l.iter().map(|v| *v as u32).collect(),
                single: o.iter().map(|v| *v > 0.0).collect(),
            })
            .collect();
        Ok((paths, Features(ctx)))
    }

    /// Rows (track · FRAMES + frame) of segment `i`'s features.
    pub fn pick(&self, f: &Features, i: usize, rows: &[usize]) -> R<Vec<f32>> {
        let at: Vec<i32> = rows.iter().map(|r| (i * TRACKS * FRAMES + r) as i32).collect();
        let at = Tensor::<1, Int>::from_data(TensorData::new(at, [rows.len()]), &self.d);
        f.0.clone().select(0, at).into_data().try_to_vec::<f32>().map_err(|e| format!("{e:?}"))
    }
}
