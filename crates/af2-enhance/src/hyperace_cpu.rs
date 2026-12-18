// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The HyperACE branch (see `hyperace.rs`) on the processor: the same
//! arithmetic in plain loops over (channels, height, width) images, every
//! step spread over the cores. Its later stages are large images with few
//! channels, so nearly all the work is passes over memory that candle
//! would make one at a time on one core. The hypergraph block, which is
//! small, still runs through candle.
//!
//! 3x3 convolutions are nine matrix products, each reading the padded
//! image at a fixed offset: with the padded rows laid end to end, the
//! window for tap (dy, dx) is the flat image shifted by dy rows and dx
//! columns, so the product runs over the padded width and the two spare
//! columns are dropped after.

use rayon::prelude::*;

use crate::cpu_transformer::mm_par;
use crate::roformer::{R, W};
use crate::tensor::{Dev, T};

/// An image: `c` channels of `h` rows of `w`.
#[derive(Clone)]
pub(crate) struct Img {
    pub c: usize,
    pub h: usize,
    pub w: usize,
    pub d: Vec<f32>,
}

impl Img {
    fn new(c: usize, h: usize, w: usize) -> Img {
        Img { c, h, w, d: vec![0.0; c * h * w] }
    }
    fn plane(&self) -> usize {
        self.h * self.w
    }
    fn add(mut self, o: &Img) -> Img {
        self.d.par_iter_mut().zip(o.d.par_iter()).for_each(|(a, b)| *a += b);
        self
    }
    fn cat(parts: Vec<Img>) -> Img {
        let (h, w) = (parts[0].h, parts[0].w);
        let c = parts.iter().map(|p| p.c).sum();
        let mut d = Vec::with_capacity(c * h * w);
        for p in parts {
            d.extend_from_slice(&p.d);
        }
        Img { c, h, w, d }
    }
    fn channels(&self, from: usize, n: usize) -> Img {
        let p = self.plane();
        Img { c: n, h: self.h, w: self.w, d: self.d[from * p..(from + n) * p].to_vec() }
    }
    fn to_t(&self) -> T<3> {
        T::from_vec(self.d.clone(), [self.c, self.h, self.w], &Dev::Cpu)
    }
    fn from_t(t: T<3>) -> Img {
        let [c, h, w] = t.dims();
        Img { c, h, w, d: t.into_vec() }
    }
}

fn silu(x: f32) -> f32 {
    x / (1.0 + (-x).exp())
}

/// A (rows, cols) matrix, row-major.
struct M {
    o: usize,
    i: usize,
    d: Vec<f32>,
}

fn m2(w: &W, name: &str) -> R<M> {
    let a = w.arr(name)?;
    let o = a.shape[0];
    Ok(M { o, i: a.len() / o, d: a.data.clone() })
}

/// A linear layer's (out, in) weight as (in, out).
fn m2t(w: &W, name: &str) -> R<M> {
    let a = m2(w, name)?;
    let mut d = vec![0.0; a.d.len()];
    for r in 0..a.o {
        for c in 0..a.i {
            d[c * a.o + r] = a.d[r * a.i + c];
        }
    }
    Ok(M { o: a.i, i: a.o, d })
}

fn conv1(x: &Img, m: &M) -> Img {
    let n = x.plane();
    let mut y = Img::new(m.o, x.h, x.w);
    mm_par(m.o, n, x.c, &m.d, m.i, &x.d, n, &mut y.d, n, false);
    y
}

/// A 3x3 convolution (padding 1, no bias) as its nine taps, each (out, in).
struct Conv3 {
    o: usize,
    c: usize,
    taps: Vec<Vec<f32>>,
}

impl Conv3 {
    fn load(w: &W, name: &str) -> R<Conv3> {
        let a = w.arr(name)?;
        if a.shape.len() != 4 || a.shape[2] != 3 || a.shape[3] != 3 {
            return Err(format!("The model file's {name} is not a 3x3 convolution."));
        }
        let (o, c) = (a.shape[0], a.shape[1]);
        let taps = (0..9)
            .map(|t| (0..o * c).map(|k| a.data[k * 9 + t]).collect())
            .collect();
        Ok(Conv3 { o, c, taps })
    }
    fn run(&self, x: &Img) -> Img {
        let (c, h, w) = (x.c, x.h, x.w);
        debug_assert_eq!(c, self.c);
        let wp = w + 2;
        let rs = (h + 2) * wp;
        // Two spare values at the end: the last tap's window runs past
        // the last padded row by two.
        let mut p = vec![0.0f32; c * rs + 2];
        p[..c * rs].par_chunks_mut(rs).zip(x.d.par_chunks(h * w)).for_each(|(pc, xc)| {
            for i in 0..h {
                pc[(i + 1) * wp + 1..(i + 1) * wp + 1 + w].copy_from_slice(&xc[i * w..(i + 1) * w]);
            }
        });
        let n = h * wp;
        let mut out = vec![0.0f32; self.o * n];
        for (t, tap) in self.taps.iter().enumerate() {
            let off = (t / 3) * wp + t % 3;
            mm_par(self.o, n, c, tap, c, &p[off..], rs, &mut out, n, t > 0);
        }
        let mut y = Img::new(self.o, h, w);
        y.d.par_chunks_mut(w).enumerate().for_each(|(r, row)| {
            let (oc, i) = (r / h, r % h);
            row.copy_from_slice(&out[oc * n + i * wp..oc * n + i * wp + w]);
        });
        y
    }
}

/// InstanceNorm2d (affine, eps 1e-8), then SiLU if `act`: statistics in
/// double precision.
struct Norm {
    g: Vec<f32>,
    b: Vec<f32>,
}

impl Norm {
    fn load(w: &W, p: &str) -> R<Norm> {
        Ok(Norm { g: w.arr(&format!("{p}.weight"))?.data.clone(), b: w.arr(&format!("{p}.bias"))?.data.clone() })
    }
    fn run(&self, mut x: Img, act: bool) -> Img {
        let (h, w) = (x.h, x.w);
        let n = (h * w) as f64;
        // Sums a row at a time across the cores, then per channel.
        let rows: Vec<(f64, f64)> = x
            .d
            .par_chunks(w)
            .map(|r| r.iter().fold((0.0, 0.0), |(s, q), &v| (s + v as f64, q + (v as f64) * (v as f64))))
            .collect();
        let stats: Vec<(f32, f32)> = rows
            .chunks(h)
            .enumerate()
            .map(|(c, rs)| {
                let (s, q) = rs.iter().fold((0.0, 0.0), |(a, b), (s, q)| (a + s, b + q));
                let m = s / n;
                let v = (q / n - m * m).max(0.0);
                let k = self.g[c] as f64 / (v + 1e-8).sqrt();
                (k as f32, (self.b[c] as f64 - m * k) as f32)
            })
            .collect();
        x.d.par_chunks_mut(w).enumerate().for_each(|(r, row)| {
            let (k, b) = stats[r / h];
            if act {
                row.iter_mut().for_each(|v| *v = silu(*v * k + b));
            } else {
                row.iter_mut().for_each(|v| *v = *v * k + b);
            }
        });
        x
    }
}

/// Depthwise 3x3 (padding 1, stride (sh, sw)), 1x1, norm, SiLU.
struct Ds {
    dw: Vec<f32>, // c · 9
    pw: M,
    norm: Norm,
    sh: usize,
    sw: usize,
}

impl Ds {
    fn load(w: &W, p: &str, sh: usize, sw: usize) -> R<Ds> {
        Ok(Ds {
            dw: w.arr(&format!("{p}.dwconv.weight"))?.data.clone(),
            pw: m2(w, &format!("{p}.pwconv.weight"))?,
            norm: Norm::load(w, &format!("{p}.bn"))?,
            sh,
            sw,
        })
    }
    fn run(&self, x: &Img) -> Img {
        let (h, w) = (x.h, x.w);
        let (ho, wo) = (h.div_ceil(self.sh), w.div_ceil(self.sw));
        let mut y = Img::new(x.c, ho, wo);
        y.d.par_chunks_mut(wo).enumerate().for_each(|(r, row)| {
            let (c, i) = (r / ho, r % ho);
            let k = &self.dw[c * 9..c * 9 + 9];
            let src = &x.d[c * h * w..(c + 1) * h * w];
            let ci = i * self.sh;
            for dy in 0..3 {
                let yy = ci + dy;
                if yy == 0 || yy > h {
                    continue;
                }
                let line = &src[(yy - 1) * w..yy * w];
                for (j, o) in row.iter_mut().enumerate() {
                    let cj = j * self.sw;
                    let mut s = 0.0;
                    for dx in 0..3 {
                        let xx = cj + dx;
                        if xx >= 1 && xx <= w {
                            s += k[dy * 3 + dx] * line[xx - 1];
                        }
                    }
                    *o += s;
                }
            }
        });
        self.norm.run(conv1(&y, &self.pw), true)
    }
}

/// 1x1 convolution, norm, SiLU.
struct Conv {
    w: M,
    norm: Norm,
}

impl Conv {
    fn load(w: &W, p: &str) -> R<Conv> {
        Ok(Conv { w: m2(w, &format!("{p}.conv.weight"))?, norm: Norm::load(w, &format!("{p}.bn"))? })
    }
    fn run(&self, x: &Img) -> Img {
        self.norm.run(conv1(x, &self.w), true)
    }
}

struct C3k {
    cv1: Conv,
    cv2: Conv,
    cv3: Conv,
    m: Vec<(Ds, Ds)>,
}

impl C3k {
    fn load(w: &W, p: &str) -> R<C3k> {
        let n = w.count(&format!("{p}.m"));
        let m = (0..n)
            .map(|i| Ok((Ds::load(w, &format!("{p}.m.{i}.dsconv1"), 1, 1)?, Ds::load(w, &format!("{p}.m.{i}.dsconv2"), 1, 1)?)))
            .collect::<R<Vec<_>>>()?;
        Ok(C3k { cv1: Conv::load(w, &format!("{p}.cv1"))?, cv2: Conv::load(w, &format!("{p}.cv2"))?, cv3: Conv::load(w, &format!("{p}.cv3"))?, m })
    }
    fn run(&self, x: &Img) -> Img {
        let mut y = self.cv1.run(x);
        for (a, b) in &self.m {
            let t = b.run(&a.run(&y));
            y = y.add(&t);
        }
        self.cv3.run(&Img::cat(vec![y, self.cv2.run(x)]))
    }
}

struct C3k2 {
    cv1: Conv,
    m: C3k,
    cv2: Conv,
}

impl C3k2 {
    fn load(w: &W, p: &str) -> R<C3k2> {
        Ok(C3k2 { cv1: Conv::load(w, &format!("{p}.cv1"))?, m: C3k::load(w, &format!("{p}.m"))?, cv2: Conv::load(w, &format!("{p}.cv2"))? })
    }
    fn run(&self, x: &Img) -> Img {
        self.cv2.run(&self.m.run(&self.cv1.run(x)))
    }
}

/// PyTorch's bilinear weights (corners not aligned) from `n` to `m`
/// samples: for each output sample, its two inputs and their weights.
fn taps(n: usize, m: usize) -> Vec<(usize, usize, f32)> {
    let scale = n as f32 / m as f32;
    (0..m)
        .map(|i| {
            let src = ((i as f32 + 0.5) * scale - 0.5).max(0.0);
            let i0 = (src.floor() as usize).min(n - 1);
            let i1 = (i0 + 1).min(n - 1);
            (i0, i1, src - i0 as f32)
        })
        .collect()
}

fn resize(x: &Img, h2: usize, w2: usize) -> Img {
    let (c, h, w) = (x.c, x.h, x.w);
    if h == h2 && w == w2 {
        return x.clone();
    }
    let tw = taps(w, w2);
    let th = taps(h, h2);
    let mut y = Img::new(c, h2, w2);
    y.d.par_chunks_mut(w2).enumerate().for_each(|(r, row)| {
        let (ch, i) = (r / h2, r % h2);
        let (a, b, l) = if h == h2 { (i, i, 0.0) } else { th[i] };
        let ra = &x.d[(ch * h + a) * w..(ch * h + a + 1) * w];
        let rb = &x.d[(ch * h + b) * w..(ch * h + b + 1) * w];
        for (j, o) in row.iter_mut().enumerate() {
            let (p, q, m) = if w == w2 { (j, j, 0.0) } else { tw[j] };
            let va = ra[p] * (1.0 - m) + ra[q] * m;
            let vb = rb[p] * (1.0 - m) + rb[q] * m;
            *o = va * (1.0 - l) + vb * l;
        }
    });
    y
}

struct C3ah {
    cv1: Conv,
    cv2: Conv,
    cv3: Conv,
    ahc: crate::hyperace::C3ah,
}

impl C3ah {
    fn run(&self, x: &Img) -> Img {
        let lat = self.cv1.run(x);
        let h = Img::from_t(self.ahc.ahc(self.cv2.run(x).to_t()));
        self.cv3.run(&Img::cat(vec![h, lat]))
    }
}

struct TfcBlock {
    n1: Norm,
    c1: Conv3,
    n2: Norm,
    l1: M, // (in, out): rows `o` = in, columns `i` = out
    n3: Norm,
    l2: M,
    n4: Norm,
    c2: Conv3,
    sc: M,
}

/// A linear layer along the width: (c, h, w) by (w, o).
fn across(x: &Img, m: &M) -> Img {
    // `m` is (in, out): rows `o`, columns `i`.
    assert_eq!(x.w, m.o, "TDF width");
    let mut y = Img::new(x.c, x.h, m.i);
    mm_par(x.c * x.h, m.i, x.w, &x.d, x.w, &m.d, m.i, &mut y.d, m.i, false);
    y
}

impl TfcBlock {
    fn load(w: &W, p: &str) -> R<TfcBlock> {
        let n = |s: &str| Norm::load(w, &format!("{p}.{s}"));
        Ok(TfcBlock {
            n1: n("tfc1.0")?,
            c1: Conv3::load(w, &format!("{p}.tfc1.2.weight"))?,
            n2: n("tdf.0")?,
            l1: m2t(w, &format!("{p}.tdf.2.weight"))?,
            n3: n("tdf.3")?,
            l2: m2t(w, &format!("{p}.tdf.5.weight"))?,
            n4: n("tfc2.0")?,
            c2: Conv3::load(w, &format!("{p}.tfc2.2.weight"))?,
            sc: m2(w, &format!("{p}.shortcut.weight"))?,
        })
    }
    fn run(&self, x: Img) -> Img {
        let s = conv1(&x, &self.sc);
        let x = self.c1.run(&self.n1.run(x, true));
        let t = across(&self.n3.run(across(&self.n2.run(x.clone(), true), &self.l1), true), &self.l2);
        let x = x.add(&t);
        self.c2.run(&self.n4.run(x, true)).add(&s)
    }
}

struct Shuffle {
    conv: Ds,
    tfc: Vec<TfcBlock>,
}

impl Shuffle {
    fn run(&self, x: &Img) -> Img {
        let y = self.conv.run(x);
        let (c, h, w) = (y.c / 2, y.h, y.w);
        let n = h * w;
        // (c, 2, h, w) to (c, h, 2w): each pixel's two channels side by side.
        let mut z = Img::new(c, h, 2 * w);
        z.d.par_chunks_mut(2 * n).enumerate().for_each(|(ch, out)| {
            let a = &y.d[2 * ch * n..(2 * ch + 1) * n];
            let b = &y.d[(2 * ch + 1) * n..(2 * ch + 2) * n];
            for p in 0..n {
                out[2 * p] = a[p];
                out[2 * p + 1] = b[p];
            }
        });
        self.tfc.iter().fold(z, |y, b| b.run(y))
    }
}

pub(crate) struct CpuSegm {
    stem: Ds,
    stages: Vec<(Ds, C3k2)>,
    fuse: Conv,
    high: Vec<C3ah>,
    high_fuse: Conv,
    low: Vec<C3k>,
    final_fuse: Conv,
    split: [usize; 3],
    h_to: Vec<Conv>,
    gamma: Vec<Vec<f32>>,
    skip: Vec<Conv>,
    up: Vec<C3k2>,
    final_d2: C3k2,
    head: Vec<Shuffle>,
    final_conv: Conv3,
    bins: usize,
}

impl CpuSegm {
    pub fn load(w: &W, p: &str, bins: usize) -> R<CpuSegm> {
        let b = format!("{p}.backbone");
        let strides = [(2, 1), (2, 1), (2, 2), (2, 2)];
        let stages = ["p2", "p3", "p4", "p5"]
            .iter()
            .zip(strides)
            .map(|(s, (sh, sw))| Ok((Ds::load(w, &format!("{b}.{s}.0"), sh, sw)?, C3k2::load(w, &format!("{b}.{s}.1"))?)))
            .collect::<R<Vec<_>>>()?;
        let h = format!("{p}.hyperace");
        let nh = w.count(&format!("{h}.high_order_branch"));
        let nl = w.count(&format!("{h}.low_order_branch"));
        let high = (0..nh)
            .map(|i| {
                let q = format!("{h}.high_order_branch.{i}");
                Ok(C3ah {
                    cv1: Conv::load(w, &format!("{q}.cv1"))?,
                    cv2: Conv::load(w, &format!("{q}.cv2"))?,
                    cv3: Conv::load(w, &format!("{q}.cv3"))?,
                    ahc: crate::hyperace::C3ah::load(w, &q, &Dev::Cpu)?,
                })
            })
            .collect::<R<Vec<_>>>()?;
        let low = (0..nl).map(|i| C3k::load(w, &format!("{h}.low_order_branch.{i}"))).collect::<R<Vec<_>>>()?;
        let fuse = Conv::load(w, &format!("{h}.fuse_conv"))?;
        let c_mid = fuse.w.o;
        let ch = w.arr(&format!("{h}.high_order_branch.0.cv1.conv.weight"))?.shape[1];
        let cl = w.arr(&format!("{h}.low_order_branch.0.cv1.conv.weight"))?.shape[1];
        let dc = format!("{p}.decoder");
        let names = ["d5", "d4", "d3", "d2"];
        let u = format!("{p}.upsample_head");
        let head = (1..=4)
            .map(|i| {
                let bp = format!("{u}.block{i}");
                let nb = w.count(&format!("{bp}.out_conv.blocks"));
                Ok(Shuffle {
                    conv: Ds::load(w, &format!("{bp}.conv"), 1, 1)?,
                    tfc: (0..nb).map(|j| TfcBlock::load(w, &format!("{bp}.out_conv.blocks.{j}"))).collect::<R<Vec<_>>>()?,
                })
            })
            .collect::<R<Vec<_>>>()?;
        Ok(CpuSegm {
            stem: Ds::load(w, &format!("{b}.stem"), 2, 1)?,
            stages,
            fuse,
            high,
            high_fuse: Conv::load(w, &format!("{h}.high_order_fuse"))?,
            low,
            final_fuse: Conv::load(w, &format!("{h}.final_fuse"))?,
            split: [ch, cl, c_mid - ch - cl],
            h_to: names.iter().map(|n| Conv::load(w, &format!("{dc}.h_to_{n}"))).collect::<R<Vec<_>>>()?,
            gamma: names.iter().map(|n| Ok(w.arr(&format!("{dc}.fusion_{n}.gamma"))?.data.clone())).collect::<R<Vec<_>>>()?,
            skip: ["p5", "p4", "p3", "p2"].iter().map(|n| Conv::load(w, &format!("{dc}.skip_{n}"))).collect::<R<Vec<_>>>()?,
            up: ["d5", "d4", "d3"].iter().map(|n| C3k2::load(w, &format!("{dc}.up_{n}"))).collect::<R<Vec<_>>>()?,
            final_d2: C3k2::load(w, &format!("{dc}.final_d2"))?,
            head,
            final_conv: Conv3::load(w, &format!("{u}.final_conv.weight"))?,
            bins,
        })
    }

    /// The transformer features (T, bands, dim), flat, to the mask
    /// (T, bins · 4), showing `rec` each stage's output.
    pub fn traced(&self, x: &[f32], t: usize, bands: usize, dim: usize, rec: &mut dyn FnMut(&str, &Img)) -> Vec<f32> {
        // (T, bands, dim) to (dim, T, bands).
        let mut img = Img::new(dim, t, bands);
        img.d.par_chunks_mut(t * bands).enumerate().for_each(|(c, plane)| {
            for (k, v) in plane.iter_mut().enumerate() {
                *v = x[k * dim + c];
            }
        });
        let mut y = self.stem.run(&img);
        rec("stem", &y);
        let mut enc = Vec::with_capacity(4);
        for (i, (down, c)) in self.stages.iter().enumerate() {
            y = c.run(&down.run(&y));
            rec(&format!("enc{i}"), &y);
            enc.push(y.clone());
        }
        let (h4, w4) = (enc[2].h, enc[2].w);
        let parts = enc.iter().map(|e| resize(e, h4, w4)).collect();
        let xb = self.fuse.run(&Img::cat(parts));
        rec("fuse", &xb);
        let [ch, cl, cs] = self.split;
        let xh = xb.channels(0, ch);
        let xl = xb.channels(ch, cl);
        let xs = xb.channels(ch + cl, cs);
        let hs: Vec<Img> = self.high.iter().map(|m| m.run(&xh)).collect();
        rec("high0", &hs[0]);
        let hf = self.high_fuse.run(&Img::cat(hs));
        let lo = self.low.iter().fold(xl, |a, m| m.run(&a));
        rec("low", &lo);
        let hace = self.final_fuse.run(&Img::cat(vec![hf, lo, xs]));
        rec("hace", &hace);

        let fuse_h = |dd: Img, i: usize| {
            let mut add = self.h_to[i].run(&resize(&hace, dd.h, dd.w));
            let p = add.plane();
            add.d.par_chunks_mut(p).zip(&self.gamma[i]).for_each(|(pl, g)| pl.iter_mut().for_each(|v| *v *= g));
            dd.add(&add)
        };
        let mut dd = fuse_h(self.skip[0].run(&enc[3]), 0);
        for (i, lvl) in [2usize, 1, 0].iter().enumerate() {
            let e = &enc[*lvl];
            let upd = self.up[i].run(&resize(&dd, e.h, e.w)).add(&self.skip[i + 1].run(e));
            dd = fuse_h(upd, i + 1);
        }
        let d2 = self.final_d2.run(&dd);
        rec("dec", &d2);
        let mut y = resize(&d2, t, d2.w);
        for (i, s) in self.head.iter().enumerate() {
            if std::env::var_os("AF2_SEGM_STAGES").is_some() {
                rec(&format!("head{}conv", i + 1), &s.conv.run(&y));
            }
            y = s.run(&y);
            rec(&format!("head{}", i + 1), &y);
        }
        if y.w != self.bins {
            y = resize(&y, t, self.bins);
        }
        let y = self.final_conv.run(&y); // 4, T, bins
        let (c, f) = (y.c, self.bins);
        // 'c t f -> t (f c)'
        let mut out = vec![0.0f32; t * f * c];
        out.par_chunks_mut(f * c).enumerate().for_each(|(ti, row)| {
            for fi in 0..f {
                for ci in 0..c {
                    row[fi * c + ci] = y.d[(ci * t + ti) * f + fi];
                }
            }
        });
        out
    }
}
