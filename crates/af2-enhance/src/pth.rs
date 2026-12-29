// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! A PyTorch checkpoint's tensors as plain arrays. The file is a zip; its
//! `data.pkl` is only read as data (candle's pickle reader: nothing in it
//! is run), and each tensor's numbers are taken from the zip entry it
//! names. Unlike candle's own loader this also keeps complex tensors (the
//! FNO models' spectral weights) and half-precision files, and skips
//! anything else in the file (an optimiser's state, settings).

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use candle_core::pickle::{Object, Stack};

/// A real tensor: its shape and numbers (row-major).
#[derive(Clone, Debug)]
pub struct Arr {
    pub shape: Vec<usize>,
    pub data: Vec<f32>,
}

impl Arr {
    pub fn len(&self) -> usize {
        self.data.len()
    }
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

/// Every tensor in a checkpoint, by name. Complex ones are split into
/// `<name>.re` and `<name>.im`.
pub type Tensors = HashMap<String, Arr>;

#[derive(Clone, Copy)]
enum Kind {
    F32,
    F16,
    Bf16,
    F64,
    C64,
}

struct Info {
    kind: Kind,
    shape: Vec<usize>,
    stride: Vec<usize>,
    offset: usize,
    entry: String,
}

fn err(m: impl std::fmt::Display) -> String {
    format!("Could not read the model file: {m}")
}

/// A tensor's description from its pickled `_rebuild_tensor_v2` call.
fn info(obj: Object, dir: &str) -> Option<Info> {
    let (callable, args) = obj.reduce().ok()?;
    let (callable, args) = match callable {
        Object::Class { module_name, class_name }
            if module_name == "torch._utils" && class_name == "_rebuild_parameter" =>
        {
            let mut a = args.tuple().ok()?;
            a.remove(0).reduce().ok()?
        }
        Object::Class { module_name, class_name }
            if module_name == "torch._tensor" && class_name == "_rebuild_from_type_v2" =>
        {
            let mut a = args.tuple().ok()?;
            let c = a.remove(0);
            (c, a.remove(1))
        }
        c => (c, args),
    };
    match callable {
        Object::Class { module_name, class_name }
            if module_name == "torch._utils" && class_name == "_rebuild_tensor_v2" => {}
        _ => return None,
    }
    let mut a = args.tuple().ok()?;
    if a.len() < 4 {
        return None;
    }
    let ints = |o: Object| -> Option<Vec<usize>> {
        o.tuple().ok()?.into_iter().map(|v| v.int_or_long().ok().map(|v| v as usize)).collect()
    };
    let stride = ints(a.remove(3))?;
    let shape = ints(a.remove(2))?;
    let offset = a.remove(1).int_or_long().ok()? as usize;
    let mut storage = a.remove(0).persistent_load().ok()?.tuple().ok()?;
    if storage.len() < 3 {
        return None;
    }
    let key = storage.remove(2).unicode().ok()?;
    let (_, class) = storage.remove(1).class().ok()?;
    let kind = match class.as_str() {
        "FloatStorage" => Kind::F32,
        "HalfStorage" => Kind::F16,
        "BFloat16Storage" => Kind::Bf16,
        "DoubleStorage" => Kind::F64,
        "ComplexFloatStorage" => Kind::C64,
        _ => return None,
    };
    Some(Info { kind, shape, stride, offset, entry: format!("{dir}/{key}") })
}

/// The state dict inside whatever the file holds: the dict itself, or
/// under `state_dict` / `model` / `model_state_dict`.
fn state_dict(obj: Object) -> Vec<(Object, Object)> {
    let Ok(d) = obj.dict() else { return Vec::new() };
    let is_tensor = |v: &Object| matches!(v, Object::Reduce { .. });
    if d.iter().any(|(_, v)| is_tensor(v)) {
        return d;
    }
    for want in ["state_dict", "model", "model_state_dict"] {
        if let Some(i) = d.iter().position(|(k, _)| matches!(k, Object::Unicode(s) if s == want)) {
            let mut d = d;
            return d.swap_remove(i).1.dict().unwrap_or_default();
        }
    }
    Vec::new()
}

/// Reads every tensor of the checkpoint at `path`.
pub fn read(path: &Path) -> Result<Tensors, String> {
    let file = std::fs::File::open(path).map_err(err)?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(err)?;
    let pkl = (0..zip.len())
        .filter_map(|i| zip.by_index(i).ok().and_then(|f| f.name().ok().map(|n| n.to_string())))
        .find(|n| n.ends_with("data.pkl"))
        .ok_or_else(|| err("no data.pkl"))?;
    let dir = pkl.strip_suffix(".pkl").unwrap_or(&pkl).to_string();
    let obj = {
        let r = zip.by_name(&pkl).map_err(err)?;
        let mut r = std::io::BufReader::new(r);
        let mut stack = Stack::empty();
        stack.read_loop(&mut r).map_err(err)?;
        stack.finalize().map_err(err)?
    };
    let mut infos = Vec::new();
    for (k, v) in state_dict(obj) {
        let Ok(name) = k.unicode() else { continue };
        if let Some(i) = info(v, &dir) {
            infos.push((name, i));
        }
    }
    // Several tensors can share one storage: read each entry once, a few
    // at a time (the zip checks every byte's sum, which takes longer than
    // the disk does).
    let mut entries: Vec<&str> = infos.iter().map(|(_, i)| i.entry.as_str()).collect();
    entries.sort_unstable();
    entries.dedup();
    let raw: HashMap<String, Vec<u8>> = {
        use rayon::prelude::*;
        const READERS: usize = 8;
        (0..READERS)
            .into_par_iter()
            .map(|reader| -> Result<Vec<(String, Vec<u8>)>, String> {
                let file = std::fs::File::open(path).map_err(err)?;
                let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(err)?;
                // Dealt out in turn, so that each gets big and small ones.
                entries
                    .iter()
                    .skip(reader)
                    .step_by(READERS)
                    .map(|e| {
                        let mut f = zip.by_name(e).map_err(err)?;
                        let mut b = Vec::with_capacity(f.size() as usize);
                        f.read_to_end(&mut b).map_err(err)?;
                        Ok((e.to_string(), b))
                    })
                    .collect()
            })
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect()
    };
    let mut out = Tensors::new();
    for (name, i) in infos {
        let b = &raw[&i.entry];
        let (size, parts) = match i.kind {
            Kind::F32 => (4, 1),
            Kind::F16 | Kind::Bf16 => (2, 1),
            Kind::F64 => (8, 1),
            Kind::C64 => (8, 2),
        };
        let n: usize = i.shape.iter().product();
        // Any strides (a transposed view is stored as it was saved).
        let rank = i.shape.len();
        let mut idx = vec![0usize; rank];
        let mut vals: Vec<Vec<f32>> = vec![Vec::with_capacity(n); parts];
        let mut dense = vec![1usize; rank];
        for d in (0..rank.saturating_sub(1)).rev() {
            dense[d] = dense[d + 1] * i.shape[d + 1];
        }
        let contiguous = (0..rank).all(|d| i.shape[d] <= 1 || i.stride[d] == dense[d]);
        if contiguous && matches!(i.kind, Kind::F32) {
            let p = i.offset * 4;
            let bytes = b.get(p..p + n * 4).ok_or_else(|| err(format!("{name} runs past its data")))?;
            let data = bytes.chunks_exact(4).map(|e| f32::from_le_bytes([e[0], e[1], e[2], e[3]])).collect();
            out.insert(name, Arr { shape: i.shape, data });
            continue;
        }
        for _ in 0..n {
            let at = i.offset + idx.iter().zip(&i.stride).map(|(a, s)| a * s).sum::<usize>();
            let p = at * size;
            if p + size > b.len() {
                return Err(err(format!("{name} runs past its data")));
            }
            let e = &b[p..p + size];
            match i.kind {
                Kind::F32 => vals[0].push(f32::from_le_bytes([e[0], e[1], e[2], e[3]])),
                Kind::F16 => vals[0].push(half::f16::from_le_bytes([e[0], e[1]]).to_f32()),
                Kind::Bf16 => vals[0].push(half::bf16::from_le_bytes([e[0], e[1]]).to_f32()),
                Kind::F64 => vals[0].push(f64::from_le_bytes(e.try_into().unwrap()) as f32),
                Kind::C64 => {
                    vals[0].push(f32::from_le_bytes([e[0], e[1], e[2], e[3]]));
                    vals[1].push(f32::from_le_bytes([e[4], e[5], e[6], e[7]]));
                }
            }
            for d in (0..rank).rev() {
                idx[d] += 1;
                if idx[d] < i.shape[d] {
                    break;
                }
                idx[d] = 0;
            }
        }
        if parts == 2 {
            let im = vals.pop().unwrap_or_default();
            let re = vals.pop().unwrap_or_default();
            out.insert(format!("{name}.re"), Arr { shape: i.shape.clone(), data: re });
            out.insert(format!("{name}.im"), Arr { shape: i.shape, data: im });
        } else {
            out.insert(name, Arr { shape: i.shape, data: vals.pop().unwrap_or_default() });
        }
    }
    if out.is_empty() {
        return Err(err("no tensors in it"));
    }
    Ok(out)
}
