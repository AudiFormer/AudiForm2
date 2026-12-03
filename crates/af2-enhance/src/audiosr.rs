// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! AudioSR (Haohe Liu, Ke Chen, Qiao Tian, Wenwu Wang, Mark D. Plumbley,
//! "AudioSR: Versatile Audio Super-resolution at Scale", 2023; code MIT,
//! the "basic" weights Apache-2.0): rebuilds the missing top of any
//! recording (music, speech, sound) up to 48 kHz, by latent diffusion.
//!
//! The parts, written for AudiForm 2 from the paper and the published
//! model layout, so the published weights load as they are:
//! - a mel spectrogram (256 bands, 10 ms frames) of the band-limited input;
//! - a variational autoencoder squeezes it 8 times each way into a
//!   16-channel latent, which steers the diffusion;
//! - a U-Net (residual blocks with the step's embedding, and attention at
//!   three scales) turns noise into the full-band latent over a number of
//!   steps (DDIM, v-prediction, classifier-free guidance);
//! - the autoencoder's decoder gives back a full mel spectrogram, whose
//!   bottom is replaced by the input's own;
//! - a HiFi-GAN vocoder turns that into sound at 48 kHz, and the input's
//!   own spectrum is put back below its cutoff.
//!
//! Graphics card only: the processor would take many minutes per second.
//! Works in 10.24-second sections that overlap and cross-fade.

use burn::tensor::activation::{gelu, leaky_relu, silu, softmax};
use burn::tensor::module::{conv2d, conv_transpose1d};
use burn::tensor::ops::{ConvOptions, ConvTransposeOptions};
use burn::tensor::{DType, Device, Tensor, TensorData};

/// The U-Net runs in half precision (twice as fast on the card, and how
/// such models usually run); its norms work in full precision.
const HALF: DType = DType::F16;
use rustfft::num_complex::Complex32;

use crate::stft::{Spec, Stft};

pub const RATE: u32 = 48_000;
const HOP: usize = 480;
/// Mel frames per section (10.24 s), a multiple of the autoencoder's 8.
const SECTION: usize = 1024;
const CHANNELS: usize = 16;
/// Sections sampled together (the U-Net runs them in one batch: about a
/// third faster per section on a mid-range card).
const GROUP: usize = 4;
/// What the conditioning stands at when there is none (in latent units).
const UNCOND: f32 = -11.4981;

type R<T> = Result<T, String>;

// ---------------------------------------------------------------- weights

struct Ws {
    pth: candle_core::pickle::PthTensors,
    d: Device,
}

impl Ws {
    fn raw(&self, name: &str) -> R<(Vec<f32>, Vec<usize>)> {
        let t = self
            .pth
            .get(name)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("AudioSR: no weight {name}"))?;
        let dims = t.dims().to_vec();
        let v = t
            .to_dtype(candle_core::DType::F32)
            .and_then(|t| t.flatten_all())
            .and_then(|t| t.to_vec1::<f32>())
            .map_err(|e| e.to_string())?;
        Ok((v, dims))
    }

    fn t<const D: usize>(&self, name: &str) -> R<Tensor<D>> {
        let (v, dims) = self.raw(name)?;
        if dims.len() != D {
            return Err(format!("AudioSR: {name} has {} dimensions, not {D}", dims.len()));
        }
        Ok(Tensor::from_data(TensorData::new(v, dims), &self.d))
    }

    fn has(&self, name: &str) -> bool {
        self.pth.tensor_infos().contains_key(name)
    }
}

// ---------------------------------------------------------------- layers

struct Conv2 {
    w: Tensor<4>,
    b: Option<Tensor<1>>,
    opt: ConvOptions<2>,
    /// Stride 1 with even padding: (out, k*k*in) for the matrix-product
    /// path, tap-major.
    wm: Option<Tensor<2>>,
}

impl Conv2 {
    fn half(&mut self) {
        self.w = self.w.clone().cast(HALF);
        self.b = self.b.take().map(|b| b.cast(HALF));
        self.wm = self.wm.take().map(|w| w.cast(HALF));
    }

    fn load(ws: &Ws, p: &str, stride: usize, pad: usize) -> R<Conv2> {
        Self::load_padded(ws, p, stride, [(pad, pad), (pad, pad)])
    }
    fn load_padded(ws: &Ws, p: &str, stride: usize, padding: [(usize, usize); 2]) -> R<Conv2> {
        let b = if ws.has(&format!("{p}.bias")) { Some(ws.t(&format!("{p}.bias"))?) } else { None };
        let w: Tensor<4> = ws.t(&format!("{p}.weight"))?;
        let [o, c, kh, kw] = w.dims();
        let even = padding[0] == padding[1] && padding[0].0 == padding[0].1 && padding[0].0 * 2 + 1 == kh && kh == kw;
        let wm = (stride == 1 && even).then(|| w.clone().permute([0, 2, 3, 1]).reshape([o, kh * kw * c]));
        Ok(Conv2 {
            w,
            b,
            opt: ConvOptions { stride: [stride; 2], padding, dilation: [1; 2], groups: 1 },
            wm,
        })
    }
    fn run(&self, x: Tensor<4>) -> Tensor<4> {
        let Some(wm) = &self.wm else {
            return conv2d(x, self.w.clone(), self.b.clone(), self.opt.clone());
        };
        // As one matrix product: the k x k shifted copies stacked, a strip
        // of rows at a time so no buffer grows past the card's limit.
        let [b, c, h, w] = x.dims();
        let k = self.w.dims()[2];
        let p = k / 2;
        let o = wm.dims()[0];
        let rows = (MAX_COLS / (k * k * c * w * b).max(1)).clamp(1, h);
        let xp = if p > 0 { x.pad([(p, p), (p, p)], burn::tensor::ops::PadMode::Constant(0.0)) } else { x };
        let mut strips = Vec::new();
        let mut a = 0;
        while a < h {
            let n = rows.min(h - a);
            let part = xp.clone().narrow(2, a, n + 2 * p);
            let cols = if k == 1 {
                part.reshape([b, c, n * w])
            } else {
                let mut taps = Vec::with_capacity(k * k);
                for i in 0..k {
                    for j in 0..k {
                        taps.push(part.clone().narrow(2, i, n).narrow(3, j, w));
                    }
                }
                Tensor::cat(taps, 1).reshape([b, k * k * c, n * w])
            };
            let cols = cols.swap_dims(0, 1).reshape([k * k * c, b * n * w]);
            let mut y = wm.clone().matmul(cols);
            if let Some(bias) = &self.b {
                y = y + bias.clone().reshape([o, 1]);
            }
            strips.push(y.reshape([o, b, n, w]).swap_dims(0, 1));
            a += n;
        }
        if strips.len() == 1 { strips.pop().unwrap() } else { Tensor::cat(strips, 2) }
    }
}

struct Lin {
    wt: Tensor<2>,
    b: Option<Tensor<1>>,
}

impl Lin {
    fn half(&mut self) {
        self.wt = self.wt.clone().cast(HALF);
        self.b = self.b.take().map(|b| b.cast(HALF));
    }

    fn load(ws: &Ws, p: &str) -> R<Lin> {
        let w: Tensor<2> = ws.t(&format!("{p}.weight"))?;
        let b = if ws.has(&format!("{p}.bias")) { Some(ws.t(&format!("{p}.bias"))?) } else { None };
        Ok(Lin { wt: w.transpose(), b })
    }
    fn run2(&self, x: Tensor<2>) -> Tensor<2> {
        let y = x.matmul(self.wt.clone());
        match &self.b {
            Some(b) => y + b.clone().unsqueeze::<2>(),
            None => y,
        }
    }
    /// (B, N, C) to (B, N, out).
    fn run3(&self, x: Tensor<3>) -> Tensor<3> {
        let [b, n, c] = x.dims();
        let y = self.run2(x.reshape([b * n, c]));
        let o = y.dims()[1];
        y.reshape([b, n, o])
    }
}

struct GroupNorm {
    w: Tensor<1>,
    b: Tensor<1>,
    eps: f32,
}

impl GroupNorm {
    fn load(ws: &Ws, p: &str, eps: f32) -> R<GroupNorm> {
        Ok(GroupNorm { w: ws.t(&format!("{p}.weight"))?, b: ws.t(&format!("{p}.bias"))?, eps })
    }
    /// 32 groups over (B, C, H, W), in full precision.
    fn run(&self, x: Tensor<4>) -> Tensor<4> {
        let dt = x.dtype();
        let [b, c, h, w] = x.dims();
        let g = x.cast(DType::F32).reshape([b, 32, (c / 32) * h * w]);
        let mean = g.clone().mean_dim(2);
        let cen = g - mean;
        let var = cen.clone().powi_scalar(2).mean_dim(2);
        let n = (cen * (var + self.eps).sqrt().recip()).reshape([b, c, h, w]);
        (n * self.w.clone().reshape([1, c, 1, 1]) + self.b.clone().reshape([1, c, 1, 1])).cast(dt)
    }
}

struct LayerNorm {
    w: Tensor<1>,
    b: Tensor<1>,
}

impl LayerNorm {
    fn load(ws: &Ws, p: &str) -> R<LayerNorm> {
        Ok(LayerNorm { w: ws.t(&format!("{p}.weight"))?, b: ws.t(&format!("{p}.bias"))? })
    }
    fn run(&self, x: Tensor<3>) -> Tensor<3> {
        let dt = x.dtype();
        crate::gpu::layer_norm(x.cast(DType::F32), &self.w, &self.b, 1e-5).cast(dt)
    }
}

/// Nearest-neighbour doubling of H and W.
fn up2(x: Tensor<4>) -> Tensor<4> {
    let [b, c, h, w] = x.dims();
    x.reshape([b, c, h, 1, w, 1])
        .repeat_dim(3, 2)
        .repeat_dim(5, 2)
        .reshape([b, c, h * 2, w * 2])
}

/// Softmax attention of (B, H, N, d) queries over keys and values, by
/// the card's fused kernel (no N x N matrix in memory) unless
/// `AF2_PLAIN_ATTENTION` asks for the plain one.
fn attend(q: Tensor<4>, k: Tensor<4>, v: Tensor<4>) -> Tensor<4> {
    if std::env::var_os("AF2_PLAIN_ATTENTION").is_some() {
        let d = q.dims()[3] as f32;
        return softmax(q.matmul(k.swap_dims(2, 3)) / d.sqrt(), 3).matmul(v);
    }
    burn::tensor::module::attention(q, k, v, None, None, Default::default())
}

// ---------------------------------------------------------------- autoencoder

struct ResnetBlock {
    norm1: GroupNorm,
    conv1: Conv2,
    norm2: GroupNorm,
    conv2: Conv2,
    nin: Option<Conv2>,
}

impl ResnetBlock {
    fn half(&mut self) {
        self.conv1.half();
        self.conv2.half();
        if let Some(c) = &mut self.nin {
            c.half();
        }
    }

    fn load(ws: &Ws, p: &str) -> R<ResnetBlock> {
        let nin = if ws.has(&format!("{p}.nin_shortcut.weight")) {
            Some(Conv2::load(ws, &format!("{p}.nin_shortcut"), 1, 0)?)
        } else {
            None
        };
        Ok(ResnetBlock {
            norm1: GroupNorm::load(ws, &format!("{p}.norm1"), 1e-6)?,
            conv1: Conv2::load(ws, &format!("{p}.conv1"), 1, 1)?,
            norm2: GroupNorm::load(ws, &format!("{p}.norm2"), 1e-6)?,
            conv2: Conv2::load(ws, &format!("{p}.conv2"), 1, 1)?,
            nin,
        })
    }
    fn run(&self, x: Tensor<4>) -> Tensor<4> {
        let h = self.conv1.run(silu(self.norm1.run(x.clone())));
        let h = self.conv2.run(silu(self.norm2.run(h)));
        let x = match &self.nin {
            Some(c) => c.run(x),
            None => x,
        };
        x + h
    }
}

struct AttnBlock {
    norm: GroupNorm,
    q: Conv2,
    k: Conv2,
    v: Conv2,
    out: Conv2,
}

impl AttnBlock {
    fn half(&mut self) {
        for c in [&mut self.q, &mut self.k, &mut self.v, &mut self.out] {
            c.half();
        }
    }

    fn load(ws: &Ws, p: &str) -> R<AttnBlock> {
        Ok(AttnBlock {
            norm: GroupNorm::load(ws, &format!("{p}.norm"), 1e-6)?,
            q: Conv2::load(ws, &format!("{p}.q"), 1, 0)?,
            k: Conv2::load(ws, &format!("{p}.k"), 1, 0)?,
            v: Conv2::load(ws, &format!("{p}.v"), 1, 0)?,
            out: Conv2::load(ws, &format!("{p}.proj_out"), 1, 0)?,
        })
    }
    fn run(&self, x: Tensor<4>) -> Tensor<4> {
        let [b, c, h, w] = x.dims();
        let n = self.norm.run(x.clone());
        let tok = |t: Tensor<4>| t.reshape([b, 1, c, h * w]).swap_dims(2, 3); // B,1,N,C
        let a = attend(tok(self.q.run(n.clone())), tok(self.k.run(n.clone())), tok(self.v.run(n)));
        let a = a.swap_dims(2, 3).reshape([b, c, h, w]);
        x + self.out.run(a)
    }
}

struct Mid {
    b1: ResnetBlock,
    attn: AttnBlock,
    b2: ResnetBlock,
}

impl Mid {
    fn half(&mut self) {
        self.b1.half();
        self.attn.half();
        self.b2.half();
    }

    fn load(ws: &Ws, p: &str) -> R<Mid> {
        Ok(Mid {
            b1: ResnetBlock::load(ws, &format!("{p}.block_1"))?,
            attn: AttnBlock::load(ws, &format!("{p}.attn_1"))?,
            b2: ResnetBlock::load(ws, &format!("{p}.block_2"))?,
        })
    }
    fn run(&self, x: Tensor<4>) -> Tensor<4> {
        self.b2.run(self.attn.run(self.b1.run(x)))
    }
}

const LEVELS: usize = 4;

struct Encoder {
    conv_in: Conv2,
    blocks: Vec<Vec<ResnetBlock>>,
    downs: Vec<Conv2>,
    mid: Mid,
    norm_out: GroupNorm,
    conv_out: Conv2,
    quant: Conv2,
}

impl Encoder {
    fn load(ws: &Ws) -> R<Encoder> {
        let p = "first_stage_model.encoder";
        Ok(Encoder {
            conv_in: Conv2::load(ws, &format!("{p}.conv_in"), 1, 1)?,
            blocks: (0..LEVELS)
                .map(|i| (0..2).map(|j| ResnetBlock::load(ws, &format!("{p}.down.{i}.block.{j}"))).collect())
                .collect::<R<_>>()?,
            downs: (0..LEVELS - 1)
                .map(|i| Conv2::load_padded(ws, &format!("{p}.down.{i}.downsample.conv"), 2, [(0, 1), (0, 1)]))
                .collect::<R<_>>()?,
            mid: Mid::load(ws, &format!("{p}.mid"))?,
            norm_out: GroupNorm::load(ws, &format!("{p}.norm_out"), 1e-6)?,
            conv_out: Conv2::load(ws, &format!("{p}.conv_out"), 1, 1)?,
            quant: Conv2::load(ws, "first_stage_model.quant_conv", 1, 0)?,
        })
    }
    /// (1, 1, T, 256) mel to the latent's mean, (1, 16, T/8, 32).
    fn mean(&self, x: Tensor<4>) -> Tensor<4> {
        let mut h = self.conv_in.run(x);
        for i in 0..LEVELS {
            for b in &self.blocks[i] {
                h = b.run(h);
            }
            if i < LEVELS - 1 {
                h = self.downs[i].run(h);
            }
        }
        let h = self.conv_out.run(silu(self.norm_out.run(self.mid.run(h))));
        self.quant.run(h).narrow(1, 0, CHANNELS)
    }
}

struct Decoder {
    half: bool,
    post_quant: Conv2,
    conv_in: Conv2,
    mid: Mid,
    blocks: Vec<Vec<ResnetBlock>>,
    ups: Vec<Option<Conv2>>,
    norm_out: GroupNorm,
    conv_out: Conv2,
}

impl Decoder {
    /// In half precision (norms in full), as the U-Net.
    fn half(&mut self) {
        self.post_quant.half();
        self.conv_in.half();
        self.mid.half();
        self.blocks.iter_mut().flatten().for_each(ResnetBlock::half);
        self.ups.iter_mut().flatten().for_each(Conv2::half);
        self.conv_out.half();
        self.half = true;
    }

    fn load(ws: &Ws) -> R<Decoder> {
        let p = "first_stage_model.decoder";
        let mut d = Decoder {
            half: false,
            post_quant: Conv2::load(ws, "first_stage_model.post_quant_conv", 1, 0)?,
            conv_in: Conv2::load(ws, &format!("{p}.conv_in"), 1, 1)?,
            mid: Mid::load(ws, &format!("{p}.mid"))?,
            blocks: (0..LEVELS)
                .map(|i| (0..3).map(|j| ResnetBlock::load(ws, &format!("{p}.up.{i}.block.{j}"))).collect())
                .collect::<R<_>>()?,
            ups: (0..LEVELS)
                .map(|i| {
                    if i == 0 {
                        Ok(None)
                    } else {
                        Conv2::load(ws, &format!("{p}.up.{i}.upsample.conv"), 1, 1).map(Some)
                    }
                })
                .collect::<R<_>>()?,
            norm_out: GroupNorm::load(ws, &format!("{p}.norm_out"), 1e-6)?,
            conv_out: Conv2::load(ws, &format!("{p}.conv_out"), 1, 1)?,
        };
        if std::env::var_os("AF2_AUDIOSR_FULL").is_none() {
            d.half();
        }
        Ok(d)
    }
    /// (1, 16, T/8, 32) latent to (1, 1, T, 256) mel.
    fn run(&self, z: Tensor<4>) -> Tensor<4> {
        let z = if self.half { z.cast(HALF) } else { z };
        let mut h = self.mid.run(self.conv_in.run(self.post_quant.run(z)));
        for i in (0..LEVELS).rev() {
            for b in &self.blocks[i] {
                h = b.run(h);
            }
            if let Some(c) = &self.ups[i] {
                h = c.run(up2(h));
            }
        }
        self.conv_out.run(silu(self.norm_out.run(h))).cast(DType::F32)
    }
}

// ---------------------------------------------------------------- U-Net

struct Res {
    in_norm: GroupNorm,
    in_conv: Conv2,
    emb: Lin,
    out_norm: GroupNorm,
    out_conv: Conv2,
    skip: Option<Conv2>,
}

impl Res {
    fn half(&mut self) {
        self.in_conv.half();
        self.emb.half();
        self.out_conv.half();
        if let Some(s) = &mut self.skip {
            s.half();
        }
    }

    fn load(ws: &Ws, p: &str) -> R<Res> {
        let skip = if ws.has(&format!("{p}.skip_connection.weight")) {
            Some(Conv2::load(ws, &format!("{p}.skip_connection"), 1, 0)?)
        } else {
            None
        };
        Ok(Res {
            in_norm: GroupNorm::load(ws, &format!("{p}.in_layers.0"), 1e-5)?,
            in_conv: Conv2::load(ws, &format!("{p}.in_layers.2"), 1, 1)?,
            emb: Lin::load(ws, &format!("{p}.emb_layers.1"))?,
            out_norm: GroupNorm::load(ws, &format!("{p}.out_layers.0"), 1e-5)?,
            out_conv: Conv2::load(ws, &format!("{p}.out_layers.3"), 1, 1)?,
            skip,
        })
    }
    /// `emb` is the step's embedding, (B, 512).
    fn run(&self, x: Tensor<4>, emb: &Tensor<2>) -> Tensor<4> {
        let h = self.in_conv.run(silu(self.in_norm.run(x.clone())));
        let e = self.emb.run2(silu(emb.clone()));
        let [b, c] = e.dims();
        let h = h + e.reshape([b, c, 1, 1]);
        let h = self.out_conv.run(silu(self.out_norm.run(h)));
        let x = match &self.skip {
            Some(s) => s.run(x),
            None => x,
        };
        x + h
    }
}

struct SelfAttn {
    q: Lin,
    k: Lin,
    v: Lin,
    out: Lin,
}

impl SelfAttn {
    fn half(&mut self) {
        for l in [&mut self.q, &mut self.k, &mut self.v, &mut self.out] {
            l.half();
        }
    }

    fn load(ws: &Ws, p: &str) -> R<SelfAttn> {
        Ok(SelfAttn {
            q: Lin::load(ws, &format!("{p}.to_q"))?,
            k: Lin::load(ws, &format!("{p}.to_k"))?,
            v: Lin::load(ws, &format!("{p}.to_v"))?,
            out: Lin::load(ws, &format!("{p}.to_out.0"))?,
        })
    }
    /// (B, N, C), heads of 32.
    fn run(&self, x: Tensor<3>) -> Tensor<3> {
        let [b, n, c] = x.dims();
        let heads = c / 32;
        let sp = |t: Tensor<3>| t.reshape([b, n, heads, 32]).swap_dims(1, 2);
        let a = attend(sp(self.q.run3(x.clone())), sp(self.k.run3(x.clone())), sp(self.v.run3(x)));
        self.out.run3(a.swap_dims(1, 2).reshape([b, n, c]))
    }
}

struct Transformer {
    norm: GroupNorm,
    proj_in: Conv2,
    n1: LayerNorm,
    a1: SelfAttn,
    n2: LayerNorm,
    a2: SelfAttn,
    n3: LayerNorm,
    ff_in: Lin,
    ff_out: Lin,
    proj_out: Conv2,
}

impl Transformer {
    fn half(&mut self) {
        self.proj_in.half();
        self.a1.half();
        self.a2.half();
        self.ff_in.half();
        self.ff_out.half();
        self.proj_out.half();
    }

    fn load(ws: &Ws, p: &str) -> R<Transformer> {
        let t = format!("{p}.transformer_blocks.0");
        Ok(Transformer {
            norm: GroupNorm::load(ws, &format!("{p}.norm"), 1e-6)?,
            proj_in: Conv2::load(ws, &format!("{p}.proj_in"), 1, 0)?,
            n1: LayerNorm::load(ws, &format!("{t}.norm1"))?,
            a1: SelfAttn::load(ws, &format!("{t}.attn1"))?,
            n2: LayerNorm::load(ws, &format!("{t}.norm2"))?,
            a2: SelfAttn::load(ws, &format!("{t}.attn2"))?,
            n3: LayerNorm::load(ws, &format!("{t}.norm3"))?,
            ff_in: Lin::load(ws, &format!("{t}.ff.net.0.proj"))?,
            ff_out: Lin::load(ws, &format!("{t}.ff.net.2"))?,
            proj_out: Conv2::load(ws, &format!("{p}.proj_out"), 1, 0)?,
        })
    }
    fn run(&self, x: Tensor<4>) -> Tensor<4> {
        let [b, c, h, w] = x.dims();
        let y = self.proj_in.run(self.norm.run(x.clone()));
        let y = y.reshape([b, c, h * w]).swap_dims(1, 2); // B, N, C
        let y = self.a1.run(self.n1.run(y.clone())) + y;
        let y = self.a2.run(self.n2.run(y.clone())) + y;
        let f = self.ff_in.run3(self.n3.run(y.clone()));
        let half = f.dims()[2] / 2;
        let g = f.clone().narrow(2, 0, half) * gelu(f.narrow(2, half, half));
        let y = self.ff_out.run3(g) + y;
        self.proj_out.run(y.swap_dims(1, 2).reshape([b, c, h, w])) + x
    }
}

enum Layer {
    Conv(Conv2),
    Res(Res),
    Tf(Transformer),
    Down(Conv2),
    Up(Conv2),
}

impl Layer {
    fn half(&mut self) {
        match self {
            Layer::Conv(c) | Layer::Down(c) | Layer::Up(c) => c.half(),
            Layer::Res(r) => r.half(),
            Layer::Tf(t) => t.half(),
        }
    }

    fn run(&self, x: Tensor<4>, emb: &Tensor<2>) -> Tensor<4> {
        match self {
            Layer::Conv(c) | Layer::Down(c) => c.run(x),
            Layer::Res(r) => r.run(x, emb),
            Layer::Tf(t) => t.run(x),
            Layer::Up(c) => c.run(up2(x)),
        }
    }
}

struct UNet {
    /// Runs in half precision.
    half: bool,
    t1: Lin,
    t2: Lin,
    input: Vec<Vec<Layer>>,
    middle: Vec<Layer>,
    output: Vec<Vec<Layer>>,
    out_norm: GroupNorm,
    out_conv: Conv2,
}

impl UNet {
    fn load(ws: &Ws) -> R<UNet> {
        let p = "model.diffusion_model";
        // Each block's layers, told apart by their weights' names.
        let block = |b: &str| -> R<Vec<Layer>> {
            let mut out = Vec::new();
            for i in 0.. {
                let q = format!("{b}.{i}");
                let layer = if ws.has(&format!("{q}.in_layers.0.weight")) {
                    Layer::Res(Res::load(ws, &q)?)
                } else if ws.has(&format!("{q}.proj_in.weight")) {
                    Layer::Tf(Transformer::load(ws, &q)?)
                } else if ws.has(&format!("{q}.op.weight")) {
                    Layer::Down(Conv2::load(ws, &format!("{q}.op"), 2, 1)?)
                } else if ws.has(&format!("{q}.conv.weight")) {
                    Layer::Up(Conv2::load(ws, &format!("{q}.conv"), 1, 1)?)
                } else if ws.has(&format!("{q}.weight")) {
                    Layer::Conv(Conv2::load(ws, &q, 1, 1)?)
                } else {
                    break;
                };
                out.push(layer);
            }
            Ok(out)
        };
        let count = |b: &str| (0..).take_while(|i| ws.pth.tensor_infos().keys().any(|k| k.starts_with(&format!("{b}.{i}.")))).count();
        let ni = count(&format!("{p}.input_blocks"));
        let no = count(&format!("{p}.output_blocks"));
        let mut u = UNet {
            t1: Lin::load(ws, &format!("{p}.time_embed.0"))?,
            t2: Lin::load(ws, &format!("{p}.time_embed.2"))?,
            half: false,
            input: (0..ni).map(|i| block(&format!("{p}.input_blocks.{i}"))).collect::<R<_>>()?,
            middle: block(&format!("{p}.middle_block"))?,
            output: (0..no).map(|i| block(&format!("{p}.output_blocks.{i}"))).collect::<R<_>>()?,
            out_norm: GroupNorm::load(ws, &format!("{p}.out.0"), 1e-5)?,
            out_conv: Conv2::load(ws, &format!("{p}.out.2"), 1, 1)?,
        };
        if std::env::var_os("AF2_AUDIOSR_FULL").is_none() {
            for blk in u.input.iter_mut().chain(std::iter::once(&mut u.middle)).chain(u.output.iter_mut()) {
                blk.iter_mut().for_each(Layer::half);
            }
            u.out_conv.half();
            u.half = true;
        }
        Ok(u)
    }

    /// `x` (B, 32, T, F) at diffusion step `t`: the predicted v, (B, 16, T, F).
    fn run(&self, x: Tensor<4>, t: usize, d: &Device) -> Tensor<4> {
        let b = x.dims()[0];
        let half = 64;
        let mut e = Vec::with_capacity(128);
        let freqs: Vec<f32> = (0..half)
            .map(|i| (-(10_000f32).ln() * i as f32 / half as f32).exp())
            .collect();
        e.extend(freqs.iter().map(|f| (t as f32 * f).cos()));
        e.extend(freqs.iter().map(|f| (t as f32 * f).sin()));
        let e: Tensor<2> = Tensor::from_data(TensorData::new(e, [1, 128]), d).repeat_dim(0, b);
        let mut emb = self.t2.run2(silu(self.t1.run2(e)));
        let mut h = x;
        if self.half {
            emb = emb.cast(HALF);
            h = h.cast(HALF);
        }
        let mut hs = Vec::with_capacity(self.input.len());
        for blk in &self.input {
            h = blk.iter().fold(h, |h, l| l.run(h, &emb));
            hs.push(h.clone());
        }
        h = self.middle.iter().fold(h, |h, l| l.run(h, &emb));
        for blk in &self.output {
            let skip = hs.pop().expect("as many skips as output blocks");
            h = Tensor::cat(vec![h, skip], 1);
            h = blk.iter().fold(h, |h, l| l.run(h, &emb));
        }
        self.out_conv.run(silu(self.out_norm.run(h))).cast(DType::F32)
    }
}

// ---------------------------------------------------------------- vocoder

/// A 1-D convolution as one matrix product: the input's `k` shifted
/// copies stacked, times the weight laid out to match (the card's matrix
/// products are many times faster than its convolutions).
struct C1 {
    /// (out, k * in), tap-major.
    wm: Tensor<2>,
    b: Tensor<2>,
    k: usize,
    pad: usize,
    dil: usize,
    /// The product in half precision (the weight is kept so).
    half: bool,
}

/// Positions worked on at once (bounds the stacked copies' memory).
const C1_BLOCK: usize = 65_536;
/// The most values a convolution's stacked copies may hold at once (well
/// under the card's largest buffer).
const MAX_COLS: usize = 1 << 25;

/// A vocoder convolution's weight: plain, or as PyTorch's weight norm
/// (direction `weight_v` scaled to length `weight_g` per output channel).
fn norm_weight<const D: usize>(ws: &Ws, p: &str, dim0: usize) -> R<Tensor<D>> {
    if ws.has(&format!("{p}.weight")) {
        return ws.t(&format!("{p}.weight"));
    }
    let v: Tensor<D> = ws.t(&format!("{p}.weight_v"))?;
    let g: Tensor<D> = ws.t(&format!("{p}.weight_g"))?;
    let dims = v.dims();
    let other: Vec<usize> = (0..D).filter(|&i| i != dim0).collect();
    let mut n = v.clone().powi_scalar(2);
    for &i in other.iter().rev() {
        n = n.sum_dim(i);
    }
    let _ = dims;
    Ok(v * (g / n.sqrt()))
}

impl C1 {
    fn load(ws: &Ws, p: &str, pad: usize, dil: usize) -> R<C1> {
        let w: Tensor<3> = norm_weight(ws, p, 0)?;
        let [o, c, k] = w.dims();
        let b: Tensor<1> = ws.t(&format!("{p}.bias"))?;
        let half = std::env::var_os("AF2_AUDIOSR_FULL").is_none();
        let wm = w.swap_dims(1, 2).reshape([o, k * c]);
        Ok(C1 {
            wm: if half { wm.cast(HALF) } else { wm },
            b: b.reshape([o, 1]),
            k,
            pad,
            dil,
            half,
        })
    }
    /// (1, C, L) to (1, out, L).
    fn run(&self, x: Tensor<3>) -> Tensor<3> {
        let [_, c, l] = x.dims();
        let d = x.device();
        let z = |n: usize| Tensor::<3>::zeros([1, c, n], &d);
        let xp = if self.pad > 0 { Tensor::cat(vec![z(self.pad), x, z(self.pad)], 2) } else { x };
        let span = (self.k - 1) * self.dil;
        let mut outs = Vec::new();
        let mut a = 0;
        while a < l {
            let n = C1_BLOCK.min(MAX_COLS / (self.k * c)).max(1).min(l - a);
            let piece = xp.clone().narrow(2, a, n + span);
            let cols: Vec<Tensor<3>> = (0..self.k).map(|j| piece.clone().narrow(2, j * self.dil, n)).collect();
            let cols = Tensor::cat(cols, 1).reshape([self.k * c, n]);
            let y = if self.half {
                self.wm.clone().matmul(cols.cast(HALF)).cast(DType::F32)
            } else {
                self.wm.clone().matmul(cols)
            };
            outs.push((y + self.b.clone()).unsqueeze_dim::<3>(0));
            a += n;
        }
        if outs.len() == 1 { outs.pop().unwrap() } else { Tensor::cat(outs, 2) }
    }
}

struct VRes {
    c1: Vec<C1>,
    c2: Vec<C1>,
}

struct Vocoder {
    pre: C1,
    ups: Vec<(Tensor<3>, Tensor<1>, ConvTransposeOptions<1>)>,
    res: Vec<VRes>,
    post: C1,
}

const V_RATES: [usize; 5] = [6, 5, 4, 2, 2];
const V_KERNELS: [usize; 5] = [12, 10, 8, 4, 4];
const V_RES: [usize; 4] = [3, 7, 11, 15];

impl Vocoder {
    fn load(ws: &Ws) -> R<Vocoder> {
        let p = "first_stage_model.vocoder";
        let ups = (0..V_RATES.len())
            .map(|i| {
                let (u, k) = (V_RATES[i], V_KERNELS[i]);
                let q = format!("{p}.ups.{i}");
                // A transposed convolution's weight is (in, out, k): its
                // norm runs per input channel, as PyTorch's weight_norm does.
                Ok((
                    norm_weight(ws, &q, 0)?,
                    ws.t(&format!("{q}.bias"))?,
                    ConvTransposeOptions::new([u], [(k - u) / 2], [0], [1], 1),
                ))
            })
            .collect::<R<_>>()?;
        let pad = |k: usize, d: usize| (k * d - d) / 2;
        let res = (0..V_RATES.len() * V_RES.len())
            .map(|i| {
                let k = V_RES[i % V_RES.len()];
                let q = format!("{p}.resblocks.{i}");
                Ok(VRes {
                    c1: [1, 3, 5]
                        .iter()
                        .enumerate()
                        .map(|(j, &d)| C1::load(ws, &format!("{q}.convs1.{j}"), pad(k, d), d))
                        .collect::<R<_>>()?,
                    c2: (0..3)
                        .map(|j| C1::load(ws, &format!("{q}.convs2.{j}"), pad(k, 1), 1))
                        .collect::<R<_>>()?,
                })
            })
            .collect::<R<_>>()?;
        Ok(Vocoder {
            pre: C1::load(ws, &format!("{p}.conv_pre"), 3, 1)?,
            ups,
            res,
            post: C1::load(ws, &format!("{p}.conv_post"), 3, 1)?,
        })
    }

    /// (1, 256, T) log mel to (1, 1, T * 480) sound.
    fn run(&self, x: Tensor<3>) -> Tensor<3> {
        // Its stages need large passing buffers: start from the card's
        // memory tidied, or the pool's leftovers can slow it several times.
        x.device().memory_cleanup();
        let n = V_RES.len();
        let mut x = self.pre.run(x);
        for (i, (w, b, opt)) in self.ups.iter().enumerate() {
            x = conv_transpose1d(leaky_relu(x, 0.1), w.clone(), Some(b.clone()), opt.clone());
            let mut sum: Option<Tensor<3>> = None;
            for j in 0..n {
                let r = &self.res[i * n + j];
                let mut y = x.clone();
                for (c1, c2) in r.c1.iter().zip(&r.c2) {
                    y = c2.run(leaky_relu(c1.run(leaky_relu(y.clone(), 0.1)), 0.1)) + y;
                }
                sum = Some(match sum {
                    Some(s) => s + y,
                    None => y,
                });
            }
            x = sum.expect("resblocks") / n as f32;
            // Each stage worked out before the next is queued.
            sync(&x);
        }
        self.post.run(leaky_relu(x, 0.01)).tanh()
    }
}

// ---------------------------------------------------------------- the model

pub struct AudioSr {
    enc: Encoder,
    dec: Decoder,
    unet: UNet,
    voc: Vocoder,
    scale: f32,
    mel: Vec<Vec<f32>>,
    d: Device,
}

/// The diffusion schedule: cosine betas over 1000 steps, cumulative alphas.
fn alphas_cumprod() -> Vec<f32> {
    let s = 8e-3f64;
    let a: Vec<f64> = (0..=1000)
        .map(|i| {
            let t = i as f64 / 1000.0 + s;
            (t / (1.0 + s) * std::f64::consts::FRAC_PI_2).cos().powi(2)
        })
        .collect();
    let mut ac = Vec::with_capacity(1000);
    let mut prod = 1.0f64;
    for i in 0..1000 {
        let beta = 1.0 - (a[i + 1] / a[0]) / (a[i] / a[0]);
        prod *= 1.0 - beta;
        ac.push(prod as f32);
    }
    ac
}

/// Settings for a run.
#[derive(Debug, Clone, Copy)]
pub struct Settings {
    /// Diffusion steps (AudioSR's own default is 50 in its app, 200 in
    /// its library; more is slower and a little finer).
    pub steps: usize,
    /// Classifier-free guidance.
    pub guidance: f32,
    pub seed: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { steps: 50, guidance: 3.5, seed: 42 }
    }
}

/// Gaussian noise from a seed (Box-Muller over a 64-bit LCG), so runs repeat.
pub struct Noise(u64);

impl Noise {
    pub fn new(seed: u64) -> Noise {
        Noise(seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1))
    }
    fn uniform(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }
    pub fn take(&mut self, n: usize) -> Vec<f32> {
        (0..n)
            .map(|_| {
                let (u, v) = (self.uniform(), self.uniform());
                ((-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()) as f32
            })
            .collect()
    }
}

impl AudioSr {
    /// Loads AudioSR from its published `pytorch_model.bin` (only the
    /// weights it uses are read; nothing in the file is run). Needs a
    /// graphics card.
    pub fn load(path: &std::path::Path) -> R<AudioSr> {
        if !crate::gpu::available() {
            return Err("AudioSR needs a graphics card that AudiForm 2 can use.".into());
        }
        let pth = candle_core::pickle::PthTensors::new(path, Some("state_dict")).map_err(|e| e.to_string())?;
        let ws = Ws { pth, d: crate::gpu::device() };
        let scale = ws.raw("scale_factor")?.0.first().copied().ok_or("AudioSR: no scale factor")?;
        Ok(AudioSr {
            enc: Encoder::load(&ws)?,
            dec: Decoder::load(&ws)?,
            unet: UNet::load(&ws)?,
            voc: Vocoder::load(&ws)?,
            scale,
            mel: crate::mel::filterbank(48_000.0, 2048, 256, 20.0, 24_000.0),
            d: ws.d.clone(),
        })
    }

    /// The log mel of `x` (48 kHz), `frames` frames of 256, frame-major.
    fn log_mel(&self, x: &[f32], frames: usize) -> Vec<f32> {
        let n = 2048;
        let pad = (n - HOP) / 2;
        let len = x.len() as isize;
        let at = |i: isize| -> f32 {
            let mut j = i;
            loop {
                if j < 0 {
                    j = -j;
                } else if j >= len {
                    j = 2 * (len - 1) - j;
                } else {
                    return x[j as usize];
                }
            }
        };
        let fft = rustfft::FftPlanner::<f32>::new().plan_fft_forward(n);
        let win: Vec<f32> = (0..n)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / n as f32).cos())
            .collect();
        let mut buf = vec![Complex32::new(0.0, 0.0); n];
        let mut out = vec![(1e-5f32).ln(); frames * 256];
        let have = (x.len() + 2 * pad - n) / HOP + 1;
        for f in 0..frames.min(have) {
            let s = (f * HOP) as isize - pad as isize;
            for i in 0..n {
                buf[i] = Complex32::new(at(s + i as isize) * win[i], 0.0);
            }
            fft.process(&mut buf);
            let mag: Vec<f32> = buf[..n / 2 + 1].iter().map(|c| c.norm()).collect();
            for (m, row) in self.mel.iter().enumerate() {
                let v: f32 = row.iter().zip(&mag).map(|(a, b)| a * b).sum();
                out[f * 256 + m] = v.max(1e-5).ln();
            }
        }
        // Frames beyond the sound stay at the floor (AudioSR pads with zeros
        // after the log, which reads as silence the same way).
        for v in out[frames.min(have) * 256..].iter_mut() {
            *v = 0.0;
        }
        out
    }

    /// One 10.24-second section at 48 kHz (already normalised to a 0.5
    /// peak and cut off at `cutoff_hz`): the full-band result, same length.
    /// `noise` gives the run's randomness.
    /// Sections of 10.24 s at 48 kHz (each already normalised to a 0.5
    /// peak and cut off at the cutoff), sampled together: the U-Net sees
    /// them all at once, which uses the card far better. The full-band
    /// results, same lengths. `noise` gives the run's randomness.
    fn sections(
        &self,
        lows: &[Vec<f32>],
        s: Settings,
        noise: &mut dyn FnMut(usize) -> Vec<f32>,
        progress: &dyn Fn(f32) -> bool,
    ) -> R<Vec<Vec<f32>>> {
        let d = &self.d;
        let frames = SECTION;
        let k = lows.len();
        let mels: Vec<Vec<f32>> = lows.iter().map(|l| self.log_mel(l, frames)).collect();
        let conds: Vec<Tensor<4>> = mels
            .iter()
            .map(|lm| {
                let t = Tensor::<4>::from_data(TensorData::new(lm.clone(), [1, 1, frames, 256]), d);
                self.enc.mean(t) * self.scale
            })
            .collect();
        let one = [1, CHANNELS, frames / 8, 32];
        let lat = [k, CHANNELS, frames / 8, 32];
        let size: usize = one.iter().product();
        let uncond = Tensor::<4>::full(lat, UNCOND * self.scale, d);
        let conds = Tensor::cat(vec![Tensor::cat(conds, 0), uncond], 0);
        let draw = |noise: &mut dyn FnMut(usize) -> Vec<f32>| -> Tensor<4> {
            let mut v = Vec::with_capacity(size * k);
            for _ in 0..k {
                v.extend(noise(size));
            }
            Tensor::from_data(TensorData::new(v, lat), d)
        };
        let ac = alphas_cumprod();
        let c = 1000 / s.steps;
        let ts: Vec<usize> = (0..1000).step_by(c).map(|t| t + 1).collect();
        let n = ts.len();
        let mut x = draw(noise);
        for i in 0..n {
            if !progress(i as f32 / (n + 1) as f32) {
                return Err("Cancelled".into());
            }
            let idx = n - 1 - i;
            let t = ts[idx];
            let both = Tensor::cat(vec![Tensor::cat(vec![x.clone(), x.clone()], 0), conds.clone()], 1);
            let v2 = self.unet.run(both, t, d);
            let vc = v2.clone().narrow(0, 0, k);
            let vu = v2.narrow(0, k, k);
            let v = vu.clone() + (vc - vu) * s.guidance;
            let (sa, s1) = (ac[t].sqrt(), (1.0 - ac[t]).sqrt());
            let e = v.clone() * sa + x.clone() * s1;
            let x0 = x * sa - v * s1;
            let a = ac[t] as f64;
            let ap = if idx == 0 { ac[0] as f64 } else { ac[ts[idx - 1]] as f64 };
            let sig = ((1.0 - ap) / (1.0 - a) * (1.0 - a / ap)).sqrt();
            let z = draw(noise);
            x = x0 * ap.sqrt() as f32 + e * (1.0 - ap - sig * sig).max(0.0).sqrt() as f32 + z * sig as f32;
            // Wait for the step: left to run ahead, the queued work piles
            // up and every step gets slower.
            sync(&x);
        }
        let mut outs = Vec::with_capacity(k);
        for (j, (low, lm)) in lows.iter().zip(&mels).enumerate() {
            if !progress((n as f32 + j as f32 / k as f32) / (n + 1) as f32) {
                return Err("Cancelled".into());
            }
            // One at a time: the decoder and vocoder work at full size.
            let mel = self.dec.run(x.clone().narrow(0, j, 1) / self.scale); // 1, 1, T, 256
            let mut mel: Vec<f32> = mel.into_data().try_to_vec::<f32>().map_err(|e| format!("{e:?}"))?;
            // The input's own bands below its cutoff.
            let cb = cutoff_bin(&lm.iter().map(|v| v.exp()).collect::<Vec<_>>(), frames, 256);
            for f in 0..frames {
                mel[f * 256..f * 256 + cb].copy_from_slice(&lm[f * 256..f * 256 + cb]);
            }
            // Vocoder: (1, 256, T).
            let mut by_band = vec![0.0f32; 256 * frames];
            for f in 0..frames {
                for m in 0..256 {
                    by_band[m * frames + f] = mel[f * 256 + m];
                }
            }
            let y = self.voc.run(Tensor::from_data(TensorData::new(by_band, [1, 256, frames]), d));
            let y: Vec<f32> = y.into_data().try_to_vec::<f32>().map_err(|e| format!("{e:?}"))?;
            outs.push(keep_low(&y[..low.len().min(y.len())], low));
        }
        Ok(outs)
    }

    /// Rebuilds the top of `x` (mono, 48 kHz), whose sound stops at
    /// `cutoff_hz`. Same length back.
    pub fn run(&self, x: &[f32], cutoff_hz: f32, s: Settings, progress: &dyn Fn(f32) -> bool) -> R<Vec<f32>> {
        let sec = SECTION * HOP;
        let overlap = RATE as usize; // 1 s cross-fades
        let step = sec - overlap;
        let total = x.len();
        let mut out = vec![0.0f32; total];
        let mut weight = vec![0.0f32; total];
        let mut noise = Noise::new(s.seed);
        let starts: Vec<usize> = (0..).map(|k| k * step).take_while(|&a| a == 0 || a < total).collect();
        let fade: Vec<f32> = (0..overlap)
            .map(|i| 0.5 - 0.5 * (std::f32::consts::PI * i as f32 / (overlap - 1) as f32).cos())
            .collect();
        // Each section: where it is, its level, and its band-limited sound.
        let mut todo = Vec::new();
        for &a in &starts {
            let b = (a + sec).min(total);
            let mut chunk = x[a..b].to_vec();
            let mean = chunk.iter().sum::<f32>() / chunk.len().max(1) as f32;
            chunk.iter_mut().for_each(|v| *v -= mean);
            let peak = chunk.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            if peak < 1e-6 {
                // Silent: stays silent.
                for i in a..b {
                    weight[i] += 1.0;
                }
                continue;
            }
            chunk.iter_mut().for_each(|v| *v *= 0.5 / peak);
            chunk.resize(sec, 0.0);
            todo.push((a, b, peak, brickwall(&chunk, cutoff_hz)));
        }
        let groups: Vec<&[(usize, usize, f32, Vec<f32>)]> = todo.chunks(GROUP).collect();
        let ng = groups.len().max(1) as f32;
        for (g, group) in groups.iter().enumerate() {
            let lows: Vec<Vec<f32>> = group.iter().map(|t| t.3.clone()).collect();
            let ys = self.sections(&lows, s, &mut |len| noise.take(len), &|f| progress((g as f32 + f) / ng))?;
            for ((a, b, peak, _), y) in group.iter().zip(ys) {
                let (a, b, peak) = (*a, *b, *peak);
                let ypk = y[..b - a].iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-8);
                for i in 0..b - a {
                    let mut w = 1.0;
                    if a > 0 && i < overlap {
                        w = fade[i];
                    }
                    if b < total && i >= (b - a).saturating_sub(overlap) {
                        w *= fade[overlap - 1 - (i - (b - a - overlap))];
                    }
                    out[a + i] += y[i] / ypk * peak * w;
                    weight[a + i] += w;
                }
            }
        }
        progress(1.0);
        Ok(out
            .iter()
            .zip(&weight)
            .map(|(o, w)| if *w > 0.0 { (o / w).clamp(-1.0, 1.0) } else { 0.0 })
            .collect())
    }

    /// One section with the noise given (the reference's), for the check:
    /// `wave` 10.24 s at 48 kHz, already normalised.
    #[doc(hidden)]
    pub fn section_for_test(&self, low: &[f32], s: Settings, noises: Vec<Vec<f32>>) -> R<Vec<f32>> {
        let mut it = noises.into_iter();
        let mut ys = self.sections(&[low.to_vec()], s, &mut |_| it.next().unwrap_or_default(), &|_| true)?;
        Ok(ys.pop().unwrap_or_default())
    }

    #[doc(hidden)]
    pub fn brickwall_for_test(x: &[f32], hz: f32) -> Vec<f32> {
        brickwall(x, hz)
    }

    #[doc(hidden)]
    pub fn cond_for_test(&self, lm: Vec<f32>, frames: usize) -> Vec<f32> {
        let t = Tensor::<4>::from_data(TensorData::new(lm, [1, 1, frames, 256]), &self.d);
        self.enc.mean(t).into_data().try_to_vec::<f32>().unwrap_or_default()
    }

    #[doc(hidden)]
    pub fn unet_for_test(&self, x: Vec<f32>, shape: [usize; 4], t: usize) -> Vec<f32> {
        let x = Tensor::<4>::from_data(TensorData::new(x, shape), &self.d);
        self.unet.run(x, t, &self.d).into_data().try_to_vec::<f32>().unwrap_or_default()
    }

    #[doc(hidden)]
    pub fn decode_for_test(&self, z: Vec<f32>, shape: [usize; 4]) -> Vec<f32> {
        let z = Tensor::<4>::from_data(TensorData::new(z, shape), &self.d);
        self.dec.run(z / self.scale).into_data().try_to_vec::<f32>().unwrap_or_default()
    }

    #[doc(hidden)]
    pub fn vocode_for_test(&self, mel_by_band: Vec<f32>, frames: usize) -> Vec<f32> {
        let m = Tensor::<3>::from_data(TensorData::new(mel_by_band, [1, 256, frames]), &self.d);
        self.voc.run(m).into_data().try_to_vec::<f32>().unwrap_or_default()
    }

    #[doc(hidden)]
    pub fn log_mel_for_test(&self, x: &[f32], frames: usize) -> Vec<f32> {
        self.log_mel(x, frames)
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }
}

/// Waits until the card has done everything queued for `t`.
fn sync<const D: usize>(t: &Tensor<D>) {
    let _ = t.device().sync();
}

/// Everything above `hz` taken out (48 kHz).
fn brickwall(x: &[f32], hz: f32) -> Vec<f32> {
    let n = x.len();
    let mut planner = rustfft::FftPlanner::<f64>::new();
    let mut buf: Vec<rustfft::num_complex::Complex64> =
        x.iter().map(|&v| rustfft::num_complex::Complex64::new(v as f64, 0.0)).collect();
    planner.plan_fft_forward(n).process(&mut buf);
    let keep = (hz as f64 * n as f64 / RATE as f64) as usize + 1;
    for k in 0..n {
        let f = k.min(n - k);
        if f >= keep {
            buf[k] = rustfft::num_complex::Complex64::new(0.0, 0.0);
        }
    }
    planner.plan_fft_inverse(n).process(&mut buf);
    buf.iter().map(|c| (c.re / n as f64) as f32).collect()
}

/// AudioSR's cutoff: the last bin before the top 1.5% of the energy summed
/// over time. `mag` is frame-major, `frames` x `bins`.
fn cutoff_bin(mag: &[f32], frames: usize, bins: usize) -> usize {
    let mut e = vec![0.0f64; bins];
    for f in 0..frames {
        for k in 0..bins {
            e[k] += mag[f * bins + k] as f64;
        }
    }
    for k in 1..bins {
        e[k] += e[k - 1];
    }
    let thr = e[bins - 1] * 0.985;
    for i in 1..bins {
        if e[bins - i] < thr {
            return bins - i;
        }
    }
    0
}

/// AudioSR's last step: below the input's cutoff, the result takes the
/// input's own spectrum (matched in level at the cutoff, within 0.8 to
/// 1.2), then the whole is set to a 0.5 peak without offset.
fn keep_low(y: &[f32], low: &[f32]) -> Vec<f32> {
    let st = Stft::new(2048, 512, 2048);
    let g = st.forward(low);
    let mut o = st.forward(y);
    let bins = g.bins;
    let mag = |s: &Spec| -> Vec<f32> { s.data.iter().map(|c| c.norm()).collect() };
    let cr = cutoff_bin(&mag(&g), g.frames, bins);
    let sum_at = |s: &Spec, k: usize| -> f32 { (0..s.frames).map(|f| s.data[f * bins + k].norm()).sum() };
    let ratio = (sum_at(&g, cr) / sum_at(&o, cr).max(1e-12)).clamp(0.8, 1.2);
    for f in 0..o.frames.min(g.frames) {
        for k in 0..cr {
            o.data[f * bins + k] = g.data[f * bins + k] / ratio;
        }
    }
    let mut out = st.inverse(&o);
    out.resize(y.len(), 0.0);
    let pk = out.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-8);
    out.iter_mut().for_each(|v| *v *= 0.5 / pk);
    let mean = out.iter().sum::<f32>() / out.len().max(1) as f32;
    out.iter_mut().for_each(|v| *v -= mean);
    out
}
