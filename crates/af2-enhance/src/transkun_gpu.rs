// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Transkun's network on the graphics card (see `transkun.rs`), in full
//! precision.
//!
//! The transformer's rows stay where they are from first layer to last,
//! (segments, times, rows, dim): the attention kernel steps through memory
//! along frequency or along time, so nothing is turned round in between.
//! The search for the best notes also runs on the card, a group of threads
//! to a track: the scores it reads (170 MB for a segment) never
//! leave it. The convolutions are matrix products of every output's nine
//! inputs, channels last, with a norm of our own after them: Burn's took
//! two thirds of the whole time.

use burn::tensor::ops::PadMode;
use burn::tensor::{activation::gelu, Device, Int, Tensor, TensorData};
use burn_backend::cubecl::dtype_to_storage_type;
use burn_cubecl::{tensor::CubeTensor, Cube};
use cubecl::prelude::{CubeCount, CubeDim};

use crate::roformer::R;
use crate::transkun::{Lin, Path1, Weights, DIM, DIM_HEAD, FRAMES, HEADS, MELS, PF, PT, ROUND_UP, ROWS, TRACKS, UP, WINS};

mod k {
    use cubecl::prelude::*;

    /// The nine inputs of every output of a 3 x 3 convolution, side by side
    /// with their channels: `x` (b, h, w, c) to `out` (b · ho · wo, 9 · c).
    #[cube(launch)]
    pub fn gather_kernel<F: Float>(
        x: &Tensor<F>,
        out: &mut Tensor<F>,
        h: u32,
        w: u32,
        c: u32,
        ho: u32,
        wo: u32,
        down: u32,
        across: u32,
        top: u32,
        left: u32,
        #[define(F)] _dtype: ElemType,
    ) {
        let row = CUBE_POS_Z * CUBE_COUNT_Y + CUBE_POS_Y;
        let col = CUBE_POS_X * CUBE_DIM_X + UNIT_POS_X;
        let wide = 9 * c;
        let at = row as usize * wide as usize + col as usize;
        if col < wide && at < out.len() {
            let t = col / c;
            let picture = row / (ho * wo);
            let y = row / wo % ho * down + t / 3;
            let z = row % wo * across + t % 3;
            let mut v = F::new(0.0_f32);
            if y >= top && y < top + h && z >= left && z < left + w {
                let from = ((picture * h + y - top) * w + z - left) as usize * c as usize + (col % c) as usize;
                v = x[from];
            }
            out[at] = v;
        }
    }

    /// Per picture row (`wide` = pixels · channels) and group of channels:
    /// the sum of what lies from the group's `mean`, or of its square.
    /// `x` + `bias` (by channel) is what is summed.
    #[cube(launch)]
    pub fn spread_kernel<F: Float>(
        x: &Tensor<F>,
        bias: &Tensor<F>,
        mean: &Tensor<F>,
        out: &mut Tensor<F>,
        wide: u32,
        c: u32,
        h: u32,
        #[comptime] square: bool,
        #[comptime] threads: usize,
        #[define(F)] _dtype: ElemType,
    ) {
        let groups = CUBE_COUNT_X;
        let (g, row) = (CUBE_POS_X, CUBE_POS_Y);
        let each = c / groups;
        let n = wide / groups;
        let base = row as usize * wide as usize;
        let m = f32::cast_from(mean[(row / h * groups + g) as usize]);
        let mut parts = Shared::<[f32]>::new_slice(threads);
        let mut s = f32::new(0.0_f32);
        let mut i = UNIT_POS_X;
        while i < n {
            let ch = g * each + i % each;
            let v = f32::cast_from(x[base + (i / each * c + ch) as usize]) + f32::cast_from(bias[ch as usize]) - m;
            if square {
                s += v * v;
            } else {
                s += v;
            }
            i += CUBE_DIM_X;
        }
        parts[UNIT_POS_X as usize] = s;
        sync_cube();
        if UNIT_POS_X == 0 {
            let mut total = f32::new(0.0_f32);
            #[unroll]
            for t in 0..threads {
                total += parts[t];
            }
            out[(row * groups + g) as usize] = F::cast_from(total);
        }
    }

    /// The norm put to use, its own scale and bias, and the GELU.
    #[cube(launch)]
    pub fn even_kernel<F: Float>(
        x: &Tensor<F>,
        bias: &Tensor<F>,
        mean: &Tensor<F>,
        inv: &Tensor<F>,
        scale: &Tensor<F>,
        shift: &Tensor<F>,
        out: &mut Tensor<F>,
        wide: u32,
        c: u32,
        h: u32,
        groups: u32,
        #[comptime] bend: bool,
        #[define(F)] _dtype: ElemType,
    ) {
        let col = CUBE_POS_X * CUBE_DIM_X + UNIT_POS_X;
        if col < wide {
            let row = CUBE_POS_Y;
            let at = row as usize * wide as usize + col as usize;
            let ch = col % c;
            let k = (row / h * groups + ch / (c / groups)) as usize;
            let ch = ch as usize;
            let v = f32::cast_from(x[at]) + f32::cast_from(bias[ch]) - f32::cast_from(mean[k]);
            let mut v = v * f32::cast_from(inv[k]) * f32::cast_from(scale[ch]) + f32::cast_from(shift[ch]);
            if bend {
                v = v * (Erf::erf(v / f32::new(1.4142135_f32)) + f32::new(1.0_f32)) / f32::new(2.0_f32);
            }
            out[at] = F::cast_from(v);
        }
    }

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

/// `x` (b, h, w, c)'s nine inputs for every output of a 3 x 3 convolution,
/// and the outputs' (h, w).
fn gather(x: &Tensor<4>, stride: [usize; 2], pad: [(usize, usize); 2]) -> (Tensor<2>, [usize; 2]) {
    let [b, h, w, c] = x.dims();
    let [(top, below), (left, right)] = pad;
    let (ho, wo) = ((h + top + below - 3) / stride[0] + 1, (w + left + right - 3) / stride[1] + 1);
    let rows = b * ho * wo;
    let x = prim(x);
    let out = like(&x, [rows, 9 * c]);
    let client = x.client.clone();
    let dt = dtype_to_storage_type(x.dtype);
    let across = rows.min(32768) as u32;
    k::gather_kernel::launch(
        &client,
        CubeCount::Static((9 * c).div_ceil(THREADS) as u32, across, (rows as u32).div_ceil(across)),
        CubeDim::new_1d(THREADS as u32),
        x.into_tensor_arg(),
        out.clone().into_tensor_arg(),
        h as u32,
        w as u32,
        c as u32,
        ho as u32,
        wo as u32,
        stride[0] as u32,
        stride[1] as u32,
        top as u32,
        left as u32,
        dt,
    );
    (Tensor::from_primitive::<Cube>(out), [ho, wo])
}

/// Channels to a group's norm.
const GROUPS: usize = 4;

/// A convolution's product `x` (b · h · w, c), its `bias`, the norm over
/// each picture's groups of channels, its scale and shift, and (`bend`) the
/// GELU.
fn even(x: &Tensor<2>, [b, h, w]: [usize; 3], bias: &Tensor<1>, own: &(Tensor<1>, Tensor<1>), bend: bool) -> Tensor<2> {
    let [rows, c] = x.dims();
    let wide = w * c;
    let (x, bias) = (prim(x), prim(bias));
    let client = x.client.clone();
    let dt = dtype_to_storage_type(x.dtype);
    // Sums of short runs first, so nothing small is lost in a long one.
    let spread = |mean: &Tensor<2>, square: bool| -> Tensor<2> {
        let out = like(&x, [b * h, GROUPS]);
        k::spread_kernel::launch(
            &client,
            CubeCount::Static(GROUPS as u32, (b * h) as u32, 1),
            CubeDim::new_1d(THREADS as u32),
            x.clone().into_tensor_arg(),
            bias.clone().into_tensor_arg(),
            prim(mean).into_tensor_arg(),
            out.clone().into_tensor_arg(),
            wide as u32,
            c as u32,
            h as u32,
            square,
            THREADS,
            dt,
        );
        let each = Tensor::<2>::from_primitive::<Cube>(out).reshape([b, h, GROUPS]) / (wide / GROUPS) as f32;
        each.mean_dim(1).reshape([b, GROUPS])
    };
    let none = Tensor::<2>::from_primitive::<Cube>(like(&x, [b, GROUPS])).zeros_like();
    let mean = spread(&none, false);
    let inv = (spread(&mean, true) + 1e-5).sqrt().recip();
    let out = like(&x, [rows, c]);
    k::even_kernel::launch(
        &client,
        CubeCount::Static(wide.div_ceil(THREADS) as u32, (b * h) as u32, 1),
        CubeDim::new_1d(THREADS as u32),
        x.into_tensor_arg(),
        bias.into_tensor_arg(),
        prim(&mean).into_tensor_arg(),
        prim(&inv).into_tensor_arg(),
        prim(&own.0).into_tensor_arg(),
        prim(&own.1).into_tensor_arg(),
        out.clone().into_tensor_arg(),
        wide as u32,
        c as u32,
        h as u32,
        GROUPS as u32,
        bend,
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
    /// (9 · inputs, outputs).
    w: Tensor<2>,
    b: Tensor<1>,
    stride: [usize; 2],
    norm: Option<(Tensor<1>, Tensor<1>)>,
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
    /// With the first convolution's bias in it.
    mel_places: Tensor<2>,
    patch_places: Tensor<4>,
    track_places: Tensor<4>,
    layers: Vec<[GBlock; 2]>,
    up: Tensor<2>,
    up_b: Tensor<1>,
    /// The endings' and the beginnings' sides of a note's score, and a
    /// single frame's.
    ends: GLin,
    begins: GLin,
    single: GLin,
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
        let mel: Vec<f32> = w.mel_places.chunks(c0).flat_map(|r| r.iter().zip(&w.convs[0].b).map(|(a, b)| a + b)).collect();
        // Some of the scorer's outputs as a layer of their own.
        let part = |from: usize, n: usize| {
            let s = &w.score;
            let m = s.w.chunks(s.n).flat_map(|r| r[from..from + n].iter().copied()).collect();
            GLin::new(&Lin { w: m, b: s.b[from..from + n].to_vec(), k: s.k, n }, &d)
        };
        GpuNet {
            convs: w
                .convs
                .iter()
                .map(|c| GConv {
                    w: t(&c.matrix(), [9 * c.c, c.o], &d),
                    b: t(&c.b, [c.o], &d),
                    stride: c.stride,
                    norm: c.norm.as_ref().map(|(w, b)| (t(w, [c.o], &d), t(b, [c.o], &d))),
                })
                .collect(),
            mel_places: t(&mel, [1, MELS * c0], &d),
            patch_places: t(&w.patch_places, [1, PT, PF, DIM], &d),
            track_places: t(&w.track_places, [1, PT, TRACKS, DIM], &d),
            layers: w.layers.iter().map(|[f, t]| [block(f), block(t)]).collect(),
            up: t(&w.up, [DIM, UP * DIM], &d),
            up_b: t(&w.up_b, [DIM], &d),
            ends: part(0, DIM),
            begins: part(DIM, DIM),
            single: part(2 * DIM, 1),
            d,
        }
    }

    /// How many segments go through side by side. (Two to four are no
    /// faster, and each takes half a gigabyte more.)
    pub fn batch(&self) -> usize {
        1
    }

    /// Some segments' features (`Ears::hear`) to every track's best notes,
    /// segment after segment, and the frames' own features.
    pub fn run(&self, heard: Vec<Vec<f32>>) -> R<(Vec<Path1>, Features)> {
        // (`AF2_PROFILE=2`: each step's time, waiting for the card.)
        let prof = std::env::var("AF2_PROFILE").is_ok_and(|v| v == "2");
        let clock = std::time::Instant::now();
        let lap = |name: &str| {
            if prof {
                let _ = self.d.sync();
                eprintln!("  {name}: {:?}", clock.elapsed());
            }
        };
        let b = heard.len();
        let mut x = Tensor::<4>::from_data(TensorData::new(heard.concat(), [b, FRAMES, MELS, WINS]), &self.d);
        lap("sent");
        for (i, c) in self.convs.iter().enumerate() {
            let (nine, [h, w]) = gather(&x, c.stride, if i == 1 { ROUND_UP } else { [(1, 1); 2] });
            let y = nine.matmul(c.w.clone());
            let [_, o] = y.dims();
            let y = match &c.norm {
                Some(own) => even(&y, [b, h, w], &c.b, own, i < 4),
                None => y.reshape([b * h, w * o]) + self.mel_places.clone(),
            };
            x = y.reshape([b, h, w, o]);
            lap(&format!("conv {i}"));
        }
        // The first time and the first row have no patch.
        let x = x.pad([(1, 0), (1, 0), (0, 0)], PadMode::Constant(0.0));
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
        let side = |l: &GLin| ctx.clone().matmul(l.w.clone()) + l.b.clone().unsqueeze();
        let one = side(&self.single).reshape([b * TRACKS, FRAMES]);
        let begins = side(&self.begins).reshape([b * TRACKS, FRAMES, DIM]);
        let s = begins.matmul(side(&self.ends).reshape([b * TRACKS, FRAMES, DIM]).swap_dims(1, 2));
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
