// SPDX-License-Identifier: MIT OR Apache-2.0
//! DeepFilterNet3's three networks (encoder, ERB decoder, deep-filter
//! decoder), run a 10 ms frame at a time on plain `f32` slices: no
//! inference library. The layers and their order follow the model's ONNX
//! graphs (upstream `models/DeepFilterNet3_onnx.tar.gz`); the weights are
//! those files' values, unchanged, in `model/dfn3.bin`.
//!
//! Every buffer is made once, so a frame allocates nothing. Each channel
//! keeps its own state (the GRUs' memories and the few past frames the
//! convolutions over time look at).

use std::collections::HashMap;

pub const NB_ERB: usize = 32;
pub const NB_DF: usize = 96;
pub const DF_ORDER: usize = 5;
const CH: usize = 64;
const EMB: usize = 512;
const HID: usize = 256;

// ------------------------------------------------------------ weights

/// The tensors of `model/dfn3.bin`, by name.
pub struct Blob(HashMap<String, (Vec<usize>, Vec<f32>)>);

impl Blob {
    pub fn parse(b: &[u8]) -> Result<Blob, String> {
        let bad = || "The Voice Denoise model file is damaged.".to_string();
        if b.len() < 12 || &b[..8] != b"DFN3W1\0\0" {
            return Err(bad());
        }
        let u32_at = |o: usize| -> Result<u32, String> {
            Ok(u32::from_le_bytes(b.get(o..o + 4).ok_or_else(bad)?.try_into().unwrap()))
        };
        let n = u32_at(8)? as usize;
        let mut o = 12;
        let mut map = HashMap::new();
        for _ in 0..n {
            let l = u16::from_le_bytes(b.get(o..o + 2).ok_or_else(bad)?.try_into().unwrap()) as usize;
            o += 2;
            let name = std::str::from_utf8(b.get(o..o + l).ok_or_else(bad)?).map_err(|_| bad())?.to_string();
            o += l;
            let nd = *b.get(o).ok_or_else(bad)? as usize;
            o += 1;
            let mut dims = Vec::with_capacity(nd);
            for _ in 0..nd {
                dims.push(u32_at(o)? as usize);
                o += 4;
            }
            let count: usize = dims.iter().product();
            let raw = b.get(o..o + 4 * count).ok_or_else(bad)?;
            o += 4 * count;
            let vals = raw.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
            map.insert(name, (dims, vals));
        }
        Ok(Blob(map))
    }

    /// Tensor `name`, which must have `dims`.
    fn get(&self, name: &str, dims: &[usize]) -> Result<Vec<f32>, String> {
        match self.0.get(name) {
            Some((d, v)) if d == dims => Ok(v.clone()),
            Some((d, _)) => Err(format!("Voice Denoise model: {name} is {d:?}, not {dims:?}.")),
            None => Err(format!("Voice Denoise model: {name} is missing.")),
        }
    }
}

// ------------------------------------------------------------- maths

/// A dot product in eight lanes, so it is vectorised.
#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut acc = [0f32; 8];
    let (ac, ar) = a.as_chunks::<8>();
    let (bc, br) = b.as_chunks::<8>();
    for (x, y) in ac.iter().zip(bc) {
        for k in 0..8 {
            acc[k] += x[k] * y[k];
        }
    }
    let mut s = (acc[0] + acc[4]) + (acc[1] + acc[5]) + ((acc[2] + acc[6]) + (acc[3] + acc[7]));
    for (x, y) in ar.iter().zip(br) {
        s += x * y;
    }
    s
}

/// `y += k * x`.
#[inline]
fn axpy(y: &mut [f32], k: f32, x: &[f32]) {
    for (a, b) in y.iter_mut().zip(x) {
        *a += k * b;
    }
}

#[inline]
fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

fn relu(x: &mut [f32]) {
    for v in x {
        *v = v.max(0.0);
    }
}

// ------------------------------------------------------------- layers

/// A 1x1 convolution over channels (`[out][in]` weights and a bias),
/// on `[channels][freqs]` data.
struct Pointwise {
    w: Vec<f32>,
    b: Vec<f32>,
    out: usize,
    inp: usize,
}

impl Pointwise {
    fn load(blob: &Blob, w: &str, b: &str, out: usize, inp: usize) -> Result<Self, String> {
        Ok(Pointwise { w: blob.get(w, &[out, inp, 1, 1])?, b: blob.get(b, &[out])?, out, inp })
    }

    /// `y = relu(W x + b)`, `x` of `inp` rows, `y` of `out` rows, `f` wide.
    fn run(&self, x: &[f32], y: &mut [f32], f: usize) {
        for o in 0..self.out {
            let row = &mut y[o * f..(o + 1) * f];
            row.fill(self.b[o]);
            for i in 0..self.inp {
                axpy(row, self.w[o * self.inp + i], &x[i * f..(i + 1) * f]);
            }
        }
        relu(&mut y[..self.out * f]);
    }
}

/// A per-channel convolution along frequency: kernel 3, padding 1,
/// stride 1 or 2, no bias.
fn depthwise(w: &[f32], x: &[f32], y: &mut [f32], fin: usize, stride: usize) {
    let fout = (fin + 2 - 3) / stride + 1;
    for c in 0..CH {
        let (k, xs) = (&w[c * 3..c * 3 + 3], &x[c * fin..(c + 1) * fin]);
        for o in 0..fout {
            let mut s = 0.0;
            for (j, kj) in k.iter().enumerate() {
                let i = (o * stride + j) as isize - 1;
                if i >= 0 && (i as usize) < fin {
                    s += kj * xs[i as usize];
                }
            }
            y[c * fout + o] = s;
        }
    }
}

/// The transposed per-channel convolution that doubles the frequencies:
/// kernel 3, stride 2, padding 1, output padding 1.
fn depthwise_up(w: &[f32], x: &[f32], y: &mut [f32], fin: usize) {
    let fout = 2 * fin;
    y[..CH * fout].fill(0.0);
    for c in 0..CH {
        let (k, xs) = (&w[c * 3..c * 3 + 3], &x[c * fin..(c + 1) * fin]);
        let ys = &mut y[c * fout..(c + 1) * fout];
        for (i, xi) in xs.iter().enumerate() {
            for (j, kj) in k.iter().enumerate() {
                let o = (2 * i + j) as isize - 1;
                if o >= 0 && (o as usize) < fout {
                    ys[o as usize] += kj * xi;
                }
            }
        }
    }
}

/// A per-channel 1x1 convolution with a bias, then ReLU, added into `y`.
fn scale_add(w: &[f32], b: &[f32], x: &[f32], y: &mut [f32], f: usize) {
    for c in 0..CH {
        for k in 0..f {
            y[c * f + k] += (w[c] * x[c * f + k] + b[c]).max(0.0);
        }
    }
}

/// A grouped linear layer (`groups` x `[inp][out]`, no bias).
struct Grouped {
    w: Vec<f32>,
    groups: usize,
    inp: usize,
    out: usize,
}

impl Grouped {
    fn load(blob: &Blob, name: &str, groups: usize, inp: usize, out: usize) -> Result<Self, String> {
        Ok(Grouped { w: blob.get(name, &[groups, inp, out])?, groups, inp, out })
    }

    fn run(&self, x: &[f32], y: &mut [f32]) {
        for g in 0..self.groups {
            let ys = &mut y[g * self.out..(g + 1) * self.out];
            ys.fill(0.0);
            for i in 0..self.inp {
                let w = &self.w[(g * self.inp + i) * self.out..(g * self.inp + i + 1) * self.out];
                axpy(ys, x[g * self.inp + i], w);
            }
        }
    }
}

/// A GRU layer as ONNX has it (gates z, r, h; the reset gate applied
/// after the recurrent weights), 256 wide.
struct Gru {
    w: Vec<f32>,
    r: Vec<f32>,
    b: Vec<f32>,
}

impl Gru {
    fn load(blob: &Blob, w: &str, r: &str, b: &str) -> Result<Self, String> {
        Ok(Gru {
            w: blob.get(w, &[1, 3 * HID, HID])?,
            r: blob.get(r, &[1, 3 * HID, HID])?,
            b: blob.get(b, &[1, 6 * HID])?,
        })
    }

    /// One step: `h` is the memory, updated in place.
    fn step(&self, x: &[f32], h: &mut [f32], gx: &mut [f32], gh: &mut [f32]) {
        for j in 0..3 * HID {
            gx[j] = dot(&self.w[j * HID..(j + 1) * HID], x) + self.b[j];
            gh[j] = dot(&self.r[j * HID..(j + 1) * HID], h) + self.b[3 * HID + j];
        }
        for j in 0..HID {
            let z = sigmoid(gx[j] + gh[j]);
            let r = sigmoid(gx[HID + j] + gh[HID + j]);
            let n = (gx[2 * HID + j] + r * gh[2 * HID + j]).tanh();
            h[j] = (1.0 - z) * n + z * h[j];
        }
    }
}

// ------------------------------------------------------------ the model

pub struct Model {
    // Encoder.
    e0_w: Vec<f32>,
    e0_b: Vec<f32>,
    e1_dw: Vec<f32>,
    e1_pw: Pointwise,
    e2_dw: Vec<f32>,
    e2_pw: Pointwise,
    e3_dw: Vec<f32>,
    e3_pw: Pointwise,
    c0_w: Vec<f32>,
    c0_pw: Pointwise,
    c1_dw: Vec<f32>,
    c1_pw: Pointwise,
    df_fc_emb: Grouped,
    enc_in: Grouped,
    enc_gru: Gru,
    enc_out: Grouped,
    lsnr_w: Vec<f32>,
    lsnr_b: f32,
    // ERB decoder.
    erb_in: Grouped,
    erb_gru: [Gru; 2],
    erb_out: Grouped,
    p3: (Vec<f32>, Vec<f32>),
    t3_dw: Vec<f32>,
    t3_pw: Pointwise,
    p2: (Vec<f32>, Vec<f32>),
    t2_dw: Vec<f32>,
    t2_pw: Pointwise,
    p1: (Vec<f32>, Vec<f32>),
    t1_dw: Vec<f32>,
    t1_pw: Pointwise,
    p0: (Vec<f32>, Vec<f32>),
    out_w: Vec<f32>,
    out_b: f32,
    // Deep-filter decoder.
    df_in: Grouped,
    df_gru: [Gru; 2],
    df_skip: Grouped,
    convp_w: Vec<f32>,
    convp_pw: Pointwise,
    df_out: Grouped,
}

impl Model {
    pub fn load(blob: &Blob) -> Result<Model, String> {
        let g = |n: &str, d: &[usize]| blob.get(n, d);
        let pw = |w: &str, b: &str| Pointwise::load(blob, w, b, CH, CH);
        let dw = |n: &str| blob.get(n, &[CH, 1, 1, 3]);
        let skip = |w: &str, b: &str| -> Result<(Vec<f32>, Vec<f32>), String> {
            Ok((blob.get(w, &[CH, 1, 1, 1])?, blob.get(b, &[CH])?))
        };
        Ok(Model {
            e0_w: g("enc:onnx::Conv_282", &[CH, 1, 3, 3])?,
            e0_b: g("enc:onnx::Conv_283", &[CH])?,
            e1_dw: dw("enc:erb_conv1.0.weight")?,
            e1_pw: pw("enc:onnx::Conv_285", "enc:onnx::Conv_286")?,
            e2_dw: dw("enc:erb_conv2.0.weight")?,
            e2_pw: pw("enc:onnx::Conv_288", "enc:onnx::Conv_289")?,
            e3_dw: dw("enc:erb_conv3.0.weight")?,
            e3_pw: pw("enc:onnx::Conv_291", "enc:onnx::Conv_292")?,
            c0_w: g("enc:df_conv0.1.weight", &[CH, 1, 3, 3])?,
            c0_pw: pw("enc:onnx::Conv_294", "enc:onnx::Conv_295")?,
            c1_dw: dw("enc:df_conv1.0.weight")?,
            c1_pw: pw("enc:onnx::Conv_297", "enc:onnx::Conv_298")?,
            df_fc_emb: Grouped::load(blob, "enc:df_fc_emb.0.weight", 32, 96, 16)?,
            enc_in: Grouped::load(blob, "enc:emb_gru.linear_in.0.weight", 16, 32, 16)?,
            enc_gru: Gru::load(
                blob,
                "enc:/emb_gru/Constant_3_output_0",
                "enc:/emb_gru/Constant_4_output_0",
                "enc:/emb_gru/Constant_5_output_0",
            )?,
            enc_out: Grouped::load(blob, "enc:emb_gru.linear_out.0.weight", 16, 16, 32)?,
            lsnr_w: g("enc:onnx::MatMul_337", &[EMB, 1])?,
            lsnr_b: g("enc:lsnr_fc.0.bias", &[1])?[0],
            erb_in: Grouped::load(blob, "erb_dec:emb_gru.linear_in.0.weight", 16, 32, 16)?,
            erb_gru: [
                Gru::load(
                    blob,
                    "erb_dec:/emb_gru/Constant_3_output_0",
                    "erb_dec:/emb_gru/Constant_4_output_0",
                    "erb_dec:/emb_gru/Constant_5_output_0",
                )?,
                Gru::load(
                    blob,
                    "erb_dec:/emb_gru/Constant_9_output_0",
                    "erb_dec:/emb_gru/Constant_10_output_0",
                    "erb_dec:/emb_gru/Constant_11_output_0",
                )?,
            ],
            erb_out: Grouped::load(blob, "erb_dec:emb_gru.linear_out.0.weight", 16, 16, 32)?,
            p3: skip("erb_dec:onnx::Conv_288", "erb_dec:onnx::Conv_289")?,
            t3_dw: dw("erb_dec:convt3.0.weight")?,
            t3_pw: pw("erb_dec:onnx::Conv_291", "erb_dec:onnx::Conv_292")?,
            p2: skip("erb_dec:onnx::Conv_294", "erb_dec:onnx::Conv_295")?,
            t2_dw: dw("erb_dec:convt2.0.weight")?,
            t2_pw: pw("erb_dec:onnx::Conv_297", "erb_dec:onnx::Conv_298")?,
            p1: skip("erb_dec:onnx::Conv_300", "erb_dec:onnx::Conv_301")?,
            t1_dw: dw("erb_dec:convt1.0.weight")?,
            t1_pw: pw("erb_dec:onnx::Conv_303", "erb_dec:onnx::Conv_304")?,
            p0: skip("erb_dec:onnx::Conv_306", "erb_dec:onnx::Conv_307")?,
            out_w: g("erb_dec:onnx::Conv_309", &[1, CH, 1, 3])?,
            out_b: g("erb_dec:onnx::Conv_310", &[1])?[0],
            df_in: Grouped::load(blob, "df_dec:df_gru.linear_in.0.weight", 8, 64, 32)?,
            df_gru: [
                Gru::load(blob, "df_dec:onnx::GRU_291", "df_dec:onnx::GRU_292", "df_dec:onnx::GRU_293")?,
                Gru::load(blob, "df_dec:onnx::GRU_311", "df_dec:onnx::GRU_312", "df_dec:onnx::GRU_313")?,
            ],
            df_skip: Grouped::load(blob, "df_dec:df_skip.weight", 16, 32, 16)?,
            convp_w: g("df_dec:df_convp.1.weight", &[10, 32, 5, 1])?,
            convp_pw: Pointwise::load(blob, "df_dec:onnx::Conv_268", "df_dec:onnx::Conv_269", 10, 10)?,
            df_out: Grouped::load(blob, "df_dec:df_out.0.weight", 16, 16, 60)?,
        })
    }
}

/// One channel's memories and working buffers.
#[derive(Clone)]
pub struct Chan {
    /// The last three frames of the ERB features and of the complex
    /// features (oldest first), for the encoder's first convolutions.
    erb_hist: [[f32; NB_ERB]; 3],
    spec_hist: [[f32; 2 * NB_DF]; 3],
    /// The last five `c0` the deep-filter decoder saw (oldest first).
    c0_hist: Vec<f32>,
    h_enc: Vec<f32>,
    h_erb: [Vec<f32>; 2],
    h_df: [Vec<f32>; 2],
    // Outputs kept between the encoder and the decoders.
    pub e0: Vec<f32>,
    pub e1: Vec<f32>,
    pub e2: Vec<f32>,
    pub e3: Vec<f32>,
    pub c0: Vec<f32>,
    pub emb: Vec<f32>,
    // Scratch.
    a: Vec<f32>,
    b: Vec<f32>,
    v: Vec<f32>,
    w: Vec<f32>,
    gx: Vec<f32>,
    gh: Vec<f32>,
}

impl Default for Chan {
    fn default() -> Self {
        Chan {
            erb_hist: [[0.0; NB_ERB]; 3],
            spec_hist: [[0.0; 2 * NB_DF]; 3],
            c0_hist: vec![0.0; 5 * CH * NB_DF],
            h_enc: vec![0.0; HID],
            h_erb: [vec![0.0; HID], vec![0.0; HID]],
            h_df: [vec![0.0; HID], vec![0.0; HID]],
            e0: vec![0.0; CH * NB_ERB],
            e1: vec![0.0; CH * NB_ERB / 2],
            e2: vec![0.0; CH * NB_ERB / 4],
            e3: vec![0.0; CH * NB_ERB / 4],
            c0: vec![0.0; CH * NB_DF],
            emb: vec![0.0; EMB],
            a: vec![0.0; CH * NB_DF],
            b: vec![0.0; CH * NB_DF],
            v: vec![0.0; 4096],
            w: vec![0.0; 4096],
            gx: vec![0.0; 3 * HID],
            gh: vec![0.0; 3 * HID],
        }
    }
}

impl Chan {
    /// Takes `o`'s memories, without allocating.
    pub fn copy_from(&mut self, o: &Chan) {
        self.erb_hist = o.erb_hist;
        self.spec_hist = o.spec_hist;
        self.c0_hist.copy_from_slice(&o.c0_hist);
        self.h_enc.copy_from_slice(&o.h_enc);
        for k in 0..2 {
            self.h_erb[k].copy_from_slice(&o.h_erb[k]);
            self.h_df[k].copy_from_slice(&o.h_df[k]);
        }
    }

    /// Forgets everything (a fresh start), without allocating.
    pub fn clear(&mut self) {
        self.erb_hist = [[0.0; NB_ERB]; 3];
        self.spec_hist = [[0.0; 2 * NB_DF]; 3];
        self.c0_hist.fill(0.0);
        self.h_enc.fill(0.0);
        for h in self.h_erb.iter_mut().chain(self.h_df.iter_mut()) {
            h.fill(0.0);
        }
    }
}

impl Model {
    /// The encoder on one frame's features (`erb`: 32 values; `spec`: 96
    /// real parts, then 96 imaginary ones). Returns the local SNR estimate
    /// in dB; `ch.e0..e3`, `ch.c0` and `ch.emb` hold the rest.
    pub fn encode(&self, ch: &mut Chan, erb: &[f32], spec: &[f32]) -> f32 {
        ch.erb_hist.rotate_left(1);
        ch.erb_hist[2].copy_from_slice(erb);
        ch.spec_hist.rotate_left(1);
        ch.spec_hist[2].copy_from_slice(spec);

        // e0: 3x3 over (time, ERB band), one input channel, bias, ReLU.
        for c in 0..CH {
            let k = &self.e0_w[c * 9..c * 9 + 9];
            for f in 0..NB_ERB {
                let mut s = self.e0_b[c];
                for (t, row) in ch.erb_hist.iter().enumerate() {
                    for j in 0..3 {
                        let i = (f + j) as isize - 1;
                        if i >= 0 && (i as usize) < NB_ERB {
                            s += k[t * 3 + j] * row[i as usize];
                        }
                    }
                }
                ch.e0[c * NB_ERB + f] = s.max(0.0);
            }
        }
        depthwise(&self.e1_dw, &ch.e0, &mut ch.a, NB_ERB, 2);
        self.e1_pw.run(&ch.a, &mut ch.e1, NB_ERB / 2);
        depthwise(&self.e2_dw, &ch.e1, &mut ch.a, NB_ERB / 2, 2);
        self.e2_pw.run(&ch.a, &mut ch.e2, NB_ERB / 4);
        depthwise(&self.e3_dw, &ch.e2, &mut ch.a, NB_ERB / 4, 1);
        self.e3_pw.run(&ch.a, &mut ch.e3, NB_ERB / 4);

        // c0: 3x3 in two groups (real parts feed channels 0..32, imaginary
        // parts 32..64), no bias, then 1x1 with ReLU.
        for c in 0..CH {
            let k = &self.c0_w[c * 9..c * 9 + 9];
            let part = c / 32;
            for f in 0..NB_DF {
                let mut s = 0.0;
                for (t, row) in ch.spec_hist.iter().enumerate() {
                    let row = &row[part * NB_DF..(part + 1) * NB_DF];
                    for j in 0..3 {
                        let i = (f + j) as isize - 1;
                        if i >= 0 && (i as usize) < NB_DF {
                            s += k[t * 3 + j] * row[i as usize];
                        }
                    }
                }
                ch.a[c * NB_DF + f] = s;
            }
        }
        self.c0_pw.run(&ch.a, &mut ch.c0, NB_DF);
        depthwise(&self.c1_dw, &ch.c0, &mut ch.a, NB_DF, 2);
        self.c1_pw.run(&ch.a, &mut ch.b, NB_DF / 2);
        // [channels][48] to [48][channels], then the grouped embedding.
        for c in 0..CH {
            for f in 0..NB_DF / 2 {
                ch.v[f * CH + c] = ch.b[c * (NB_DF / 2) + f];
            }
        }
        self.df_fc_emb.run(&ch.v[..CH * NB_DF / 2], &mut ch.w[..EMB]);
        relu(&mut ch.w[..EMB]);
        // Plus e3, as [8][channels].
        for c in 0..CH {
            for f in 0..NB_ERB / 4 {
                ch.w[f * CH + c] += ch.e3[c * (NB_ERB / 4) + f];
            }
        }
        self.enc_in.run(&ch.w[..EMB], &mut ch.v[..HID]);
        relu(&mut ch.v[..HID]);
        self.enc_gru.step(&ch.v[..HID], &mut ch.h_enc, &mut ch.gx, &mut ch.gh);
        self.enc_out.run(&ch.h_enc, &mut ch.emb);
        relu(&mut ch.emb);
        sigmoid(dot(&ch.emb, &self.lsnr_w) + self.lsnr_b) * 50.0 - 15.0
    }

    /// The ERB decoder: 32 band gains into `mask`.
    pub fn erb_gains(&self, ch: &mut Chan, mask: &mut [f32]) {
        let Chan { v, w, a, b, gx, gh, h_erb, emb, e0, e1, e2, e3, .. } = ch;
        self.erb_in.run(emb, &mut v[..HID]);
        relu(&mut v[..HID]);
        self.erb_gru[0].step(&v[..HID], &mut h_erb[0], gx, gh);
        let [h0, h1] = h_erb;
        self.erb_gru[1].step(h0, h1, gx, gh);
        self.erb_out.run(&h_erb[1], &mut w[..EMB]);
        relu(&mut w[..EMB]);
        // [8][channels] to [channels][8], plus the e3 pathway.
        let f3 = NB_ERB / 4;
        for c in 0..CH {
            for f in 0..f3 {
                a[c * f3 + f] = w[f * CH + c];
            }
        }
        scale_add(&self.p3.0, &self.p3.1, e3, a, f3);
        depthwise(&self.t3_dw, a, b, f3, 1);
        self.t3_pw.run(b, a, f3);
        scale_add(&self.p2.0, &self.p2.1, e2, a, f3);
        depthwise_up(&self.t2_dw, a, b, f3);
        self.t2_pw.run(b, a, 2 * f3);
        scale_add(&self.p1.0, &self.p1.1, e1, a, 2 * f3);
        depthwise_up(&self.t1_dw, a, b, 2 * f3);
        self.t1_pw.run(b, a, NB_ERB);
        scale_add(&self.p0.0, &self.p0.1, e0, a, NB_ERB);
        for (f, m) in mask.iter_mut().enumerate().take(NB_ERB) {
            let mut s = self.out_b;
            for c in 0..CH {
                for j in 0..3 {
                    let i = (f + j) as isize - 1;
                    if i >= 0 && (i as usize) < NB_ERB {
                        s += self.out_w[c * 3 + j] * a[c * NB_ERB + i as usize];
                    }
                }
            }
            *m = sigmoid(s);
        }
    }

    /// The deep-filter decoder: the filter's coefficients into `coefs`,
    /// `[96 bins][5 taps][re, im]`.
    pub fn df_coefs(&self, ch: &mut Chan, coefs: &mut [f32]) {
        let Chan { v, w, a, gx, gh, h_df, c0_hist, emb, c0, .. } = ch;
        self.df_in.run(emb, &mut v[..HID]);
        relu(&mut v[..HID]);
        self.df_gru[0].step(&v[..HID], &mut h_df[0], gx, gh);
        let [h0, h1] = h_df;
        self.df_gru[1].step(h0, h1, gx, gh);
        self.df_skip.run(emb, &mut w[..HID]);
        for (x, h) in w[..HID].iter_mut().zip(h_df[1].iter()) {
            *x += h;
        }
        self.df_out.run(&w[..HID], &mut v[..NB_DF * 2 * DF_ORDER]);
        // The c0 pathway: 5 frames x 1 over 32 channels per group, then 1x1.
        let plane = CH * NB_DF;
        c0_hist.copy_within(plane.., 0);
        c0_hist[4 * plane..].copy_from_slice(c0);
        a[..10 * NB_DF].fill(0.0);
        for o in 0..10 {
            let part = o / 5;
            let row = &mut a[o * NB_DF..(o + 1) * NB_DF];
            for i in 0..32 {
                for t in 0..5 {
                    let k = self.convp_w[(o * 32 + i) * 5 + t];
                    let x = &c0_hist[t * plane + (part * 32 + i) * NB_DF..][..NB_DF];
                    axpy(row, k, x);
                }
            }
        }
        let p = &mut w[..10 * NB_DF];
        self.convp_pw.run(&a[..10 * NB_DF], p, NB_DF);
        for f in 0..NB_DF {
            for j in 0..10 {
                coefs[f * 10 + j] = v[f * 10 + j].tanh() + p[j * NB_DF + f];
            }
        }
    }
}
