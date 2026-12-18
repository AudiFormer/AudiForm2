// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The HyperACE v2 branch of pcunwa's BS-RoFormer HyperACE models: a
//! convolutional network beside each mask estimator's band heads that
//! reads the transformer features as an image (dim channels, frames by
//! bands) and adds a full-resolution complex mask to theirs.
//!
//! Its parts, as the published script builds them: a depthwise-separable
//! backbone that halves time at every stage (and the bands too at the
//! last two); a HyperACE block (adaptive hypergraph computation, after
//! YOLOv13) over the four stages brought to one size; a gated decoder
//! back up to the second stage; then time restored and the bands doubled
//! four times by pixel shuffles, each followed by a TFC-TDF block, and a
//! 3x3 convolution to the four mask channels.
//!
//! Tensors are (channels, height = time, width = bands), batch one. 1x1
//! convolutions are matrix products, 3x3 ones nine products over shifted
//! views, depthwise ones nine weighted sums, bilinear resizing (PyTorch's,
//! corners not aligned) a product with a small matrix along each axis.

use crate::tensor::{sigmoid, softmax, Dev as Device, T as Tensor};

use crate::roformer::{R, W};

fn silu(x: Tensor<3>) -> Tensor<3> {
    x.clone() * sigmoid(x)
}

/// InstanceNorm2d (affine, eps 1e-8): each channel to zero mean and unit
/// (biased) variance over the image.
struct Norm {
    g: Tensor<3>,
    b: Tensor<3>,
}

impl Norm {
    fn load(w: &W, p: &str, d: &Device) -> R<Norm> {
        let g = w.t1(&format!("{p}.weight"), d)?;
        let c = g.dims()[0];
        Ok(Norm { g: g.reshape([c, 1, 1]), b: w.t1(&format!("{p}.bias"), d)?.reshape([c, 1, 1]) })
    }
    fn run(&self, x: Tensor<3>) -> Tensor<3> {
        // Averaged a row at a time, then the rows: one long sum loses
        // too much on the card at the head's sizes (two million values).
        let m = x.clone().mean_dim(2).mean_dim(1);
        let xc = x - m;
        let v = xc.clone().powi_scalar(2).mean_dim(2).mean_dim(1);
        let y = xc / (v + 1e-8).sqrt();
        y * self.g.clone() + self.b.clone()
    }
}

/// A 1x1 convolution's weight as (out, in).
fn w2(w: &W, name: &str, d: &Device) -> R<Tensor<2>> {
    let a = w.arr(name)?;
    let o = a.shape[0];
    Ok(Tensor::from_vec(a.data.clone(), [o, a.len() / o], d))
}

fn w4(w: &W, name: &str, d: &Device) -> R<Tensor<4>> {
    let a = w.arr(name)?;
    let s = &a.shape;
    if s.len() != 4 {
        return Err(format!("The model file's {name} is not a 2-D convolution."));
    }
    Ok(Tensor::from_vec(a.data.clone(), [s[0], s[1], s[2], s[3]], d))
}

fn conv1(x: Tensor<3>, w: &Tensor<2>) -> Tensor<3> {
    let [c, h, wd] = x.dims();
    let o = w.dims()[0];
    w.clone().matmul(x.reshape([c, h * wd])).reshape([o, h, wd])
}

/// 3x3, padding 1, stride 1.
fn conv3(x: Tensor<3>, w: &Tensor<4>) -> Tensor<3> {
    let [c, h, wd] = x.dims();
    let o = w.dims()[0];
    let p = x.pad((1, 1, 1, 1));
    let mut acc: Option<Tensor<2>> = None;
    for dy in 0..3 {
        for dx in 0..3 {
            let wt = w.clone().narrow(2, dy, 1).narrow(3, dx, 1).reshape([o, c]);
            let v = p.clone().narrow(1, dy, h).narrow(2, dx, wd).reshape([c, h * wd]);
            let t = wt.matmul(v);
            acc = Some(match acc {
                Some(a) => a + t,
                None => t,
            });
        }
    }
    acc.unwrap().reshape([o, h, wd])
}

/// Every `s`-th row (axis 1) or column (axis 2), from the first.
fn every(x: Tensor<3>, axis: usize, s: usize) -> Tensor<3> {
    if s == 1 {
        return x;
    }
    let mut dims = x.dims();
    let n = dims[axis];
    let keep = n.div_ceil(s);
    let x = if n % s != 0 { x.pad(if axis == 1 { (0, 0, 0, s - n % s) } else { (0, s - n % s, 0, 0) }) } else { x };
    dims[axis] = keep;
    if axis == 1 {
        let [c, _, wd] = dims;
        x.reshape([c, keep, s * wd]).narrow(2, 0, wd)
    } else {
        let [c, h, _] = dims;
        x.reshape([c * h * keep, s]).narrow(1, 0, 1).reshape([c, h, keep])
    }
}

/// Depthwise-separable 3x3 (padding 1, stride (sh, sw)), 1x1, norm, SiLU.
struct Ds {
    dw: Tensor<3>, // C, 3, 3
    pw: Tensor<2>,
    norm: Norm,
    sh: usize,
    sw: usize,
}

impl Ds {
    fn load(w: &W, p: &str, sh: usize, sw: usize, d: &Device) -> R<Ds> {
        let k = w4(w, &format!("{p}.dwconv.weight"), d)?;
        let c = k.dims()[0];
        Ok(Ds {
            dw: k.reshape([c, 3, 3]),
            pw: w2(w, &format!("{p}.pwconv.weight"), d)?,
            norm: Norm::load(w, &format!("{p}.bn"), d)?,
            sh,
            sw,
        })
    }
    fn run(&self, x: Tensor<3>) -> Tensor<3> {
        let [c, h, wd] = x.dims();
        let p = x.pad((1, 1, 1, 1));
        let mut acc: Option<Tensor<3>> = None;
        for dy in 0..3 {
            for dx in 0..3 {
                let k = self.dw.clone().narrow(1, dy, 1).narrow(2, dx, 1); // C,1,1
                let t = p.clone().narrow(1, dy, h).narrow(2, dx, wd) * k;
                acc = Some(match acc {
                    Some(a) => a + t,
                    None => t,
                });
            }
        }
        let _ = c;
        let y = every(every(acc.unwrap(), 1, self.sh), 2, self.sw);
        silu(self.norm.run(conv1(y, &self.pw)))
    }
}

/// 1x1 convolution, norm, SiLU.
struct Conv {
    w: Tensor<2>,
    norm: Norm,
}

impl Conv {
    fn load(w: &W, p: &str, d: &Device) -> R<Conv> {
        Ok(Conv { w: w2(w, &format!("{p}.conv.weight"), d)?, norm: Norm::load(w, &format!("{p}.bn"), d)? })
    }
    fn run(&self, x: Tensor<3>) -> Tensor<3> {
        silu(self.norm.run(conv1(x, &self.w)))
    }
}

struct C3k {
    cv1: Conv,
    cv2: Conv,
    cv3: Conv,
    m: Vec<(Ds, Ds)>,
}

impl C3k {
    fn load(w: &W, p: &str, d: &Device) -> R<C3k> {
        let n = w.count(&format!("{p}.m"));
        let m = (0..n)
            .map(|i| Ok((Ds::load(w, &format!("{p}.m.{i}.dsconv1"), 1, 1, d)?, Ds::load(w, &format!("{p}.m.{i}.dsconv2"), 1, 1, d)?)))
            .collect::<R<Vec<_>>>()?;
        Ok(C3k {
            cv1: Conv::load(w, &format!("{p}.cv1"), d)?,
            cv2: Conv::load(w, &format!("{p}.cv2"), d)?,
            cv3: Conv::load(w, &format!("{p}.cv3"), d)?,
            m,
        })
    }
    fn run(&self, x: Tensor<3>) -> Tensor<3> {
        let mut y = self.cv1.run(x.clone());
        for (a, b) in &self.m {
            y = y.clone() + b.run(a.run(y));
        }
        self.cv3.run(Tensor::cat(vec![y, self.cv2.run(x)], 0))
    }
}

struct C3k2 {
    cv1: Conv,
    m: C3k,
    cv2: Conv,
}

impl C3k2 {
    fn load(w: &W, p: &str, d: &Device) -> R<C3k2> {
        Ok(C3k2 {
            cv1: Conv::load(w, &format!("{p}.cv1"), d)?,
            m: C3k::load(w, &format!("{p}.m"), d)?,
            cv2: Conv::load(w, &format!("{p}.cv2"), d)?,
        })
    }
    fn run(&self, x: Tensor<3>) -> Tensor<3> {
        self.cv2.run(self.m.run(self.cv1.run(x)))
    }
}

/// PyTorch's bilinear weights (corners not aligned) from `n` to `m`
/// samples, as an (n, m) matrix.
fn resize_matrix(n: usize, m: usize, d: &Device) -> Tensor<2> {
    let mut v = vec![0.0f32; n * m];
    let scale = n as f32 / m as f32;
    for i in 0..m {
        let src = ((i as f32 + 0.5) * scale - 0.5).max(0.0);
        let i0 = (src.floor() as usize).min(n - 1);
        let i1 = (i0 + 1).min(n - 1);
        let l = src - i0 as f32;
        v[i0 * m + i] += 1.0 - l;
        v[i1 * m + i] += l;
    }
    Tensor::from_vec(v, [n, m], d)
}

fn resize(x: Tensor<3>, h2: usize, w2_: usize) -> Tensor<3> {
    let [c, h, wd] = x.dims();
    let d = x.device();
    let x = if wd != w2_ { x.reshape([c * h, wd]).matmul(resize_matrix(wd, w2_, &d)).reshape([c, h, w2_]) } else { x };
    if h != h2 {
        x.swap_dims(1, 2).reshape([c * w2_, h]).matmul(resize_matrix(h, h2, &d)).reshape([c, w2_, h2]).swap_dims(1, 2)
    } else {
        x
    }
}

pub(crate) struct C3ah {
    cv1: Conv,
    cv2: Conv,
    cv3: Conv,
    proto: Tensor<2>, // E, C
    ctx: Tensor<2>,   // 2C, E·C
    q: Tensor<2>,     // C, C (transposed)
    we: Tensor<2>,
    wv: Tensor<2>,
    heads: usize,
}

impl C3ah {
    pub(crate) fn load(w: &W, p: &str, d: &Device) -> R<C3ah> {
        let a = format!("{p}.ahc");
        let lin = |n: &str| w2(w, &format!("{a}.{n}.weight"), d).map(|t| t.transpose());
        Ok(C3ah {
            cv1: Conv::load(w, &format!("{p}.cv1"), d)?,
            cv2: Conv::load(w, &format!("{p}.cv2"), d)?,
            cv3: Conv::load(w, &format!("{p}.cv3"), d)?,
            proto: w2(w, &format!("{a}.adaptive_hyperedge_gen.global_proto"), d)?,
            ctx: lin("adaptive_hyperedge_gen.context_mapper")?,
            q: lin("adaptive_hyperedge_gen.query_proj")?,
            we: lin("hypergraph_conv.W_e")?,
            wv: lin("hypergraph_conv.W_v")?,
            heads: 8,
        })
    }

    pub(crate) fn ahc(&self, x: Tensor<3>) -> Tensor<3> {
        let [c, h, wd] = x.dims();
        let n = h * wd;
        let e = self.proto.dims()[0];
        let hd = c / self.heads;
        let xf = x.reshape([c, n]).transpose(); // N, C
        let avg = xf.clone().mean_dim(0);
        let max = xf.clone().max_dim(0);
        let ctx = Tensor::cat(vec![avg, max], 1).matmul(self.ctx.clone()).reshape([e, c]);
        let pr = self.proto.clone() + ctx;
        let z = xf.clone().matmul(self.q.clone()).reshape([n, self.heads, hd]).swap_dims(0, 1); // h N hd
        let pt = pr.reshape([e, self.heads, hd]).swap_dims(0, 1).swap_dims(1, 2); // h hd E
        let sim = z.matmul(pt) * (hd as f32).powf(-0.5); // h N E
        let s = sim.mean_dim(0).reshape([n, e]);
        let a = softmax(s.transpose(), 1); // E, N
        let fm = a.clone().matmul(xf.clone());
        let fm = fm.clone().matmul(self.we.clone());
        let fm = fm.clone() * sigmoid(fm);
        let xo = a.transpose().matmul(fm).matmul(self.wv.clone());
        let xo = xo.clone() * sigmoid(xo);
        (xf + xo).transpose().reshape([c, h, wd])
    }

    fn run(&self, x: Tensor<3>) -> Tensor<3> {
        let lat = self.cv1.run(x.clone());
        let h = self.ahc(self.cv2.run(x));
        self.cv3.run(Tensor::cat(vec![h, lat], 0))
    }
}

struct TfcBlock {
    n1: Norm,
    c1: Tensor<4>,
    n2: Norm,
    l1: Tensor<2>,
    n3: Norm,
    l2: Tensor<2>,
    n4: Norm,
    c2: Tensor<4>,
    sc: Tensor<2>,
}

fn across(x: Tensor<3>, wt: &Tensor<2>) -> Tensor<3> {
    let [c, h, wd] = x.dims();
    let o = wt.dims()[1];
    x.reshape([c * h, wd]).matmul(wt.clone()).reshape([c, h, o])
}

impl TfcBlock {
    fn load(w: &W, p: &str, d: &Device) -> R<TfcBlock> {
        let n = |s: &str| Norm::load(w, &format!("{p}.{s}"), d);
        Ok(TfcBlock {
            n1: n("tfc1.0")?,
            c1: w4(w, &format!("{p}.tfc1.2.weight"), d)?,
            n2: n("tdf.0")?,
            l1: w2(w, &format!("{p}.tdf.2.weight"), d)?.transpose(),
            n3: n("tdf.3")?,
            l2: w2(w, &format!("{p}.tdf.5.weight"), d)?.transpose(),
            n4: n("tfc2.0")?,
            c2: w4(w, &format!("{p}.tfc2.2.weight"), d)?,
            sc: w2(w, &format!("{p}.shortcut.weight"), d)?,
        })
    }
    fn run(&self, x: Tensor<3>) -> Tensor<3> {
        let s = conv1(x.clone(), &self.sc);
        let x = conv3(silu(self.n1.run(x)), &self.c1);
        let t = across(silu(self.n3.run(across(silu(self.n2.run(x.clone())), &self.l1))), &self.l2);
        let x = x + t;
        conv3(silu(self.n4.run(x)), &self.c2) + s
    }
}

struct Shuffle {
    conv: Ds,
    tfc: Vec<TfcBlock>,
}

impl Shuffle {
    fn run(&self, x: Tensor<3>) -> Tensor<3> {
        let y = self.conv.run(x);
        let [cr, h, wd] = y.dims();
        let c = cr / 2;
        // (c, 2, h, w) to (c, h, w, 2) to (c, h, 2w).
        let y = y.reshape([c, 2, h * wd]).swap_dims(1, 2).reshape([c, h, wd * 2]);
        self.tfc.iter().fold(y, |y, b| b.run(y))
    }
}

pub(crate) struct Net {
    stem: Ds,
    stages: Vec<(Ds, C3k2)>,
    fuse: Conv,
    high: Vec<C3ah>,
    high_fuse: Conv,
    low: Vec<C3k>,
    final_fuse: Conv,
    split: [usize; 3],
    h_to: Vec<Conv>,   // d5, d4, d3, d2
    gamma: Vec<Tensor<3>>,
    skip: Vec<Conv>,   // p5, p4, p3, p2
    up: Vec<C3k2>,     // d5, d4, d3
    final_d2: C3k2,
    head: Vec<Shuffle>,
    final_conv: Tensor<4>,
    bins: usize,
}

impl Net {
    fn load(w: &W, p: &str, _bands: usize, bins: usize, d: &Device) -> R<Net> {
        let b = format!("{p}.backbone");
        let stem = Ds::load(w, &format!("{b}.stem"), 2, 1, d)?;
        let strides = [(2, 1), (2, 1), (2, 2), (2, 2)];
        let stages = ["p2", "p3", "p4", "p5"]
            .iter()
            .zip(strides)
            .map(|(s, (sh, sw))| Ok((Ds::load(w, &format!("{b}.{s}.0"), sh, sw, d)?, C3k2::load(w, &format!("{b}.{s}.1"), d)?)))
            .collect::<R<Vec<_>>>()?;
        let h = format!("{p}.hyperace");
        let nh = w.count(&format!("{h}.high_order_branch"));
        let nl = w.count(&format!("{h}.low_order_branch"));
        let high = (0..nh).map(|i| C3ah::load(w, &format!("{h}.high_order_branch.{i}"), d)).collect::<R<Vec<_>>>()?;
        let low = (0..nl).map(|i| C3k::load(w, &format!("{h}.low_order_branch.{i}"), d)).collect::<R<Vec<_>>>()?;
        let fuse = Conv::load(w, &format!("{h}.fuse_conv"), d)?;
        let c_mid = fuse.w.dims()[0];
        let ch = w.arr(&format!("{h}.high_order_branch.0.cv1.conv.weight"))?.shape[1];
        let cl = w.arr(&format!("{h}.low_order_branch.0.cv1.conv.weight"))?.shape[1];
        let dc = format!("{p}.decoder");
        let names = ["d5", "d4", "d3", "d2"];
        let h_to = names.iter().map(|n| Conv::load(w, &format!("{dc}.h_to_{n}"), d)).collect::<R<Vec<_>>>()?;
        let gamma = names
            .iter()
            .map(|n| {
                let g = w.t1(&format!("{dc}.fusion_{n}.gamma"), d)?;
                let c = g.dims()[0];
                Ok(g.reshape([c, 1, 1]))
            })
            .collect::<R<Vec<_>>>()?;
        let skip = ["p5", "p4", "p3", "p2"].iter().map(|n| Conv::load(w, &format!("{dc}.skip_{n}"), d)).collect::<R<Vec<_>>>()?;
        let up = ["d5", "d4", "d3"].iter().map(|n| C3k2::load(w, &format!("{dc}.up_{n}"), d)).collect::<R<Vec<_>>>()?;
        let u = format!("{p}.upsample_head");
        let head = (1..=4)
            .map(|i| {
                let bp = format!("{u}.block{i}");
                let nb = w.count(&format!("{bp}.out_conv.blocks"));
                Ok(Shuffle {
                    conv: Ds::load(w, &format!("{bp}.conv"), 1, 1, d)?,
                    tfc: (0..nb).map(|j| TfcBlock::load(w, &format!("{bp}.out_conv.blocks.{j}"), d)).collect::<R<Vec<_>>>()?,
                })
            })
            .collect::<R<Vec<_>>>()?;
        Ok(Net {
            stem,
            stages,
            fuse,
            high,
            high_fuse: Conv::load(w, &format!("{h}.high_order_fuse"), d)?,
            low,
            final_fuse: Conv::load(w, &format!("{h}.final_fuse"), d)?,
            split: [ch, cl, c_mid - ch - cl],
            h_to,
            gamma,
            skip,
            up,
            final_d2: C3k2::load(w, &format!("{dc}.final_d2"), d)?,
            head,
            final_conv: w4(w, &format!("{u}.final_conv.weight"), d)?,
            bins,
        })
    }

    fn traced(&self, x: Tensor<3>, rec: &mut dyn FnMut(&str, &Tensor<3>)) -> Tensor<2> {
        let [t, _, _] = x.dims();
        let x = x.swap_dims(0, 2).swap_dims(1, 2); // dim, T, bands
        let mut y = self.stem.run(x);
        rec("stem", &y);
        let mut enc = Vec::with_capacity(4);
        for (i, (down, c)) in self.stages.iter().enumerate() {
            y = c.run(down.run(y));
            rec(&format!("enc{i}"), &y);
            enc.push(y.clone());
        }
        let [_, h4, w4_] = enc[2].dims();
        let parts = enc
            .iter()
            .enumerate()
            .map(|(i, e)| if i == 2 { e.clone() } else { resize(e.clone(), h4, w4_) })
            .collect();
        let xb = self.fuse.run(Tensor::cat(parts, 0));
        rec("fuse", &xb);
        let [ch, cl, cs] = self.split;
        let xh = xb.clone().narrow(0, 0, ch);
        let xl = xb.clone().narrow(0, ch, cl);
        let xs = xb.narrow(0, ch + cl, cs);
        let hs: Vec<Tensor<3>> = self.high.iter().map(|m| m.run(xh.clone())).collect();
        rec("high0", &hs[0]);
        let hf = self.high_fuse.run(Tensor::cat(hs, 0));
        let lo = self.low.iter().fold(xl, |a, m| m.run(a));
        rec("low", &lo);
        let hace = self.final_fuse.run(Tensor::cat(vec![hf, lo, xs], 0));
        rec("hace", &hace);

        // The decoder, p5 back up to p2.
        let size = |t: &Tensor<3>| {
            let [_, a, b] = t.dims();
            (a, b)
        };
        let fuse_h = |dd: Tensor<3>, i: usize| {
            let (a, b) = size(&dd);
            dd + self.gamma[i].clone() * self.h_to[i].run(resize(hace.clone(), a, b))
        };
        let mut dd = fuse_h(self.skip[0].run(enc[3].clone()), 0);
        for (i, lvl) in [2usize, 1, 0].iter().enumerate() {
            let (a, b) = size(&enc[*lvl]);
            let upd = self.up[i].run(resize(dd, a, b)) + self.skip[i + 1].run(enc[*lvl].clone());
            dd = fuse_h(upd, i + 1);
        }
        let d2 = self.final_d2.run(dd);
        rec("dec", &d2);
        let (_, b) = size(&d2);
        let mut y = resize(d2, t, b);
        for (i, s) in self.head.iter().enumerate() {
            let c = s.conv.run(y.clone());
            rec(&format!("head{}conv", i + 1), &c);
            y = s.run(y);
            rec(&format!("head{}", i + 1), &y);
        }
        let (_, wb) = size(&y);
        if wb != self.bins {
            y = resize(y, t, self.bins);
        }
        let y = conv3(y, &self.final_conv); // 4, T, bins
        let c = y.dims()[0];
        // 'c t f -> t (f c)'
        y.swap_dims(0, 1).swap_dims(1, 2).reshape([t, self.bins * c])
    }
}

/// The branch: on the card through Burn, on the processor in plain loops
/// (`hyperace_cpu.rs`).
pub(crate) enum Segm {
    Net(Net),
    Cpu(crate::hyperace_cpu::CpuSegm),
}

impl Segm {
    pub fn load(w: &W, p: &str, bands: usize, bins: usize, d: &Device) -> R<Segm> {
        Ok(match d {
            Device::Cpu => Segm::Cpu(crate::hyperace_cpu::CpuSegm::load(w, p, bins)?),
            _ => Segm::Net(Net::load(w, p, bands, bins, d)?),
        })
    }

    /// The transformer features (T, bands, dim) to the mask (T, bins · 4),
    /// four channels per bin.
    pub fn forward(&self, x: Tensor<3>) -> Tensor<2> {
        if std::env::var_os("AF2_PROFILE").is_some() {
            let clock = std::time::Instant::now();
            return self.traced(x, &mut |name, t| {
                let _ = t.clone().narrow(0, 0, 1).into_vec();
                eprintln!("    segm {name} {:?}: {:?}", t.dims(), clock.elapsed());
            });
        }
        self.traced(x, &mut |_, _| {})
    }

    /// `forward`, showing `rec` each stage's output.
    pub(crate) fn traced(&self, x: Tensor<3>, rec: &mut dyn FnMut(&str, &Tensor<3>)) -> Tensor<2> {
        match self {
            Segm::Net(n) => n.traced(x, rec),
            Segm::Cpu(c) => {
                let [t, bands, dim] = x.dims();
                let v = x.into_vec();
                let out = c.traced(&v, t, bands, dim, &mut |name, img| {
                    rec(name, &Tensor::from_vec(img.d.clone(), [img.c, img.h, img.w], &Device::Cpu))
                });
                let n = out.len() / t;
                Tensor::from_vec(out, [t, n], &Device::Cpu)
            }
        }
    }
}
