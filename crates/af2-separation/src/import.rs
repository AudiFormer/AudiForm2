// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Models the user brings themselves: a checkpoint (.ckpt) and the
//! settings file (.yaml) published beside it, in the layout most
//! Roformer models share (`audio`, `model`, `training` and `inference`
//! sections). The two kinds most published ones are, are taken:
//! Mel-Band Roformer (`num_bands`) and BS-Roformer (`freqs_per_bands`).
//!
//! An import copies the checkpoint into the app's own models folder and
//! adds an entry to `<data>/Audiform2/separation/models.json`, the user
//! list [`crate::catalog`] already merges with the built-in one. Its
//! checksum is the file's own, so Check still says when it changed.

use std::path::Path;

use serde_json::{json, Map, Value};
use yaml_rust2::{Yaml, YamlLoader};

use crate::{Dirs, Model};

/// What a settings file says about its model.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    /// The job spec, in the built-in list's keys.
    pub spec: Value,
    /// The parts the model was trained on (`training.instruments`).
    pub instruments: Vec<String>,
    /// The one part it gives, when it gives one and the rest is the mix
    /// minus it (`training.target_instrument`).
    pub target: Option<String>,
}

impl Draft {
    /// "Mel-Band Roformer" or "BS-Roformer".
    pub fn kind(&self) -> &'static str {
        if self.spec["arch"] == "bs" {
            "BS-Roformer"
        } else {
            "Mel-Band Roformer"
        }
    }

    /// The names of what it gives, in output order: the target and the
    /// rest, or every part.
    pub fn outputs(&self) -> Vec<String> {
        match &self.target {
            Some(t) => {
                let t = title(t);
                let rest = match self.instruments.as_slice() {
                    [a, b] if title(a) == t => title(b),
                    [a, b] if title(b) == t => title(a),
                    _ => format!("Without {}", t.to_lowercase()),
                };
                vec![t, rest]
            }
            None => self.instruments.iter().map(|s| title(s)).collect(),
        }
    }
}

/// "vocals" → "Vocals", "lead_vocals" → "Lead vocals".
fn title(s: &str) -> String {
    let s = s.trim().replace('_', " ");
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// YAML to JSON. Tags such as `!!python/tuple` are dropped and their value
/// kept (a tuple of band sizes reads as a list).
fn to_json(y: &Yaml) -> Value {
    match y {
        Yaml::Real(r) => r.parse::<f64>().map_or(Value::Null, |f| json!(f)),
        Yaml::Integer(i) => json!(i),
        Yaml::String(s) => json!(s),
        Yaml::Boolean(b) => json!(b),
        Yaml::Array(a) => Value::Array(a.iter().map(to_json).collect()),
        Yaml::Hash(h) => {
            let mut m = Map::new();
            for (k, v) in h {
                let key = match k {
                    Yaml::String(s) => s.clone(),
                    Yaml::Integer(i) => i.to_string(),
                    other => format!("{other:?}"),
                };
                m.insert(key, to_json(v));
            }
            Value::Object(m)
        }
        _ => Value::Null,
    }
}

/// Reads a model's settings file.
pub fn read_config(text: &str) -> Result<Draft, String> {
    let docs = YamlLoader::load_from_str(text)
        .map_err(|e| format!("The settings file could not be read: {e}"))?;
    let doc = docs.first().map(to_json).unwrap_or(Value::Null);
    let model = &doc["model"];
    if !model.is_object() {
        return Err("This settings file has no model section. Pick the .yaml published with the model.".into());
    }
    let audio = &doc["audio"];
    let training = &doc["training"];
    let uint = |v: &Value| v.as_u64().or_else(|| v.as_f64().filter(|f| *f > 0.0).map(|f| f as u64));
    let mut spec = Map::new();
    let bs = if let Some(n) = uint(&model["num_bands"]) {
        spec.insert("arch".into(), json!("mel"));
        spec.insert("num_bands".into(), json!(n));
        false
    } else if let Some(b) = model["freqs_per_bands"].as_array().filter(|b| !b.is_empty()) {
        if b.iter().any(|x| uint(x).is_none()) {
            return Err("The model's band sizes (freqs_per_bands) could not be read.".into());
        }
        spec.insert("arch".into(), json!("bs"));
        spec.insert("freqs_per_bands".into(), Value::Array(b.iter().map(|x| json!(uint(x))).collect()));
        true
    } else {
        return Err("This model isn't a Mel-Band or BS-Roformer, the kinds AudiForm 2 can import.".into());
    };
    let rate = uint(&model["sample_rate"]).or_else(|| uint(&audio["sample_rate"])).unwrap_or(44_100);
    let n_fft = uint(&model["stft_n_fft"]).unwrap_or(2048);
    spec.insert("sample_rate".into(), json!(rate));
    spec.insert("n_fft".into(), json!(n_fft));
    spec.insert("hop".into(), json!(uint(&model["stft_hop_length"]).unwrap_or(if bs { 512 } else { 441 })));
    spec.insert("win".into(), json!(uint(&model["stft_win_length"]).unwrap_or(n_fft)));
    spec.insert("heads".into(), json!(uint(&model["heads"]).unwrap_or(8)));
    spec.insert("dim_head".into(), json!(uint(&model["dim_head"]).unwrap_or(64)));
    spec.insert("chunk_size".into(), json!(uint(&audio["chunk_size"]).unwrap_or(352_800)));
    spec.insert("num_overlap".into(), json!(uint(&doc["inference"]["num_overlap"]).unwrap_or(2).clamp(1, 8)));
    if model["mid_side"].as_bool() == Some(true) {
        spec.insert("mid_side".into(), json!(true));
    }
    let instruments: Vec<String> = training["instruments"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let mut target = training["target_instrument"].as_str().map(str::to_string).filter(|t| !t.trim().is_empty());
    // One part and no target: that part and the rest.
    if target.is_none() && instruments.len() == 1 {
        target = instruments.first().cloned();
    }
    if target.is_none() && instruments.len() < 2 {
        return Err("The settings file doesn't say what the model separates (training: instruments).".into());
    }
    Ok(Draft {
        spec: Value::Object(spec),
        instruments,
        target,
    })
}

/// A list id for `name` not taken in `catalog`: "custom-my-choir-2".
pub fn new_id(name: &str, catalog: &[Model]) -> String {
    let slug: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let base = format!("custom-{}", if slug.is_empty() { "model" } else { &slug });
    let mut id = base.clone();
    let mut n = 2;
    while catalog.iter().any(|m| m.id == id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// The list entry for an imported model. `outputs` are the names the user
/// gave the results (as many as [`Draft::outputs`]).
pub fn entry(draft: &Draft, id: &str, name: &str, category: &str, outputs: &[String], sha256: &str, bytes: u64) -> Model {
    let names = draft.outputs();
    let out = |k: usize| outputs.get(k).filter(|s| !s.trim().is_empty()).cloned().unwrap_or_else(|| names[k].clone());
    let (target_name, rest_name, stems) = if draft.target.is_some() {
        (out(0), out(1), Vec::new())
    } else {
        let stems: Vec<crate::Stem> = (0..names.len()).map(|k| crate::Stem { name: out(k), sdr: None }).collect();
        (stems[0].name.clone(), stems.get(1).map(|s| s.name.clone()).unwrap_or_default(), stems)
    };
    Model {
        id: id.into(),
        name: name.trim().into(),
        category: category.into(),
        sdr: None,
        sdr_note: String::new(),
        target_name,
        rest_name,
        stems,
        author: String::new(),
        page: String::new(),
        url: String::new(),
        sha256: sha256.into(),
        bytes,
        licence: String::new(),
        cutoff: None,
        runner: String::new(),
        hidden: false,
        variants: Vec::new(),
        input_cutoff_hz: None,
        steps: Vec::new(),
        custom: true,
        kind: String::new(),
        parts_splitter: false,
        parts: None,
        then_drums: None,
        keep: None,
        everything_else: false,
        surround: false,
        surrounds_by: None,
        spec: draft.spec.clone(),
    }
    .brought_up_to_date()
}

/// The user list's file.
fn user_list(dirs: &Dirs) -> std::path::PathBuf {
    dirs.own.join("models.json")
}

fn read_list(dirs: &Dirs) -> Result<Vec<Value>, String> {
    match std::fs::read_to_string(user_list(dirs)) {
        Ok(t) => serde_json::from_str(&t).map_err(|e| format!("{} could not be read: {e}", user_list(dirs).display())),
        Err(_) => Ok(Vec::new()),
    }
}

fn write_list(dirs: &Dirs, list: &[Value]) -> Result<(), String> {
    let p = user_list(dirs);
    let _ = std::fs::create_dir_all(&dirs.own);
    let text = serde_json::to_string_pretty(list).map_err(|e| e.to_string())?;
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("Could not save {}: {e}", p.display()))?;
    std::fs::rename(&tmp, &p).map_err(|e| format!("Could not save {}: {e}", p.display()))
}

/// Whether `file` is in the models folder itself.
pub fn in_folder(dirs: &Dirs, file: &Path) -> bool {
    file.parent() == Some(dirs.own.join("models").as_path())
}

/// Copies `ckpt` into the models folder as `m` and adds `m` to the user
/// list. One the user put in that folder is renamed, not kept twice. Returns the copy's checksum and size, which the saved entry
/// carries.
pub fn import(dirs: &Dirs, ckpt: &Path, mut m: Model) -> Result<Model, String> {
    let dest = dirs.own_model_path(&m);
    if let Some(d) = dest.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("Could not make {}: {e}", d.display()))?;
    }
    let part = dest.with_extension("ckpt.part");
    std::fs::copy(ckpt, &part).map_err(|e| format!("Could not copy {}: {e}", ckpt.display()))?;
    let done = (|| {
        m.sha256 = crate::sha256_file(&part)?;
        m.bytes = std::fs::metadata(&part).map(|x| x.len()).unwrap_or(0);
        std::fs::rename(&part, &dest).map_err(|e| format!("Could not save {}: {e}", dest.display()))?;
        let mut list = read_list(dirs)?;
        list.retain(|v| v["id"] != m.id.as_str());
        list.push(serde_json::to_value(&m).map_err(|e| e.to_string())?);
        write_list(dirs, &list)
    })();
    if let Err(e) = done {
        let _ = std::fs::remove_file(&part);
        if ckpt != dest {
            let _ = std::fs::remove_file(&dest);
        }
        return Err(e);
    }
    if in_folder(dirs, ckpt) && ckpt != dest {
        // (Left behind, it is only a spare copy.)
        let _ = std::fs::remove_file(ckpt);
    }
    Ok(m)
}

/// Lists the imported model `id` under `category` and `kind` from now on.
pub fn place(dirs: &Dirs, id: &str, category: &str, kind: &str) -> Result<(), String> {
    let mut list = read_list(dirs)?;
    for v in list.iter_mut().filter(|v| v["id"] == id) {
        v["category"] = category.into();
        v["kind"] = kind.into();
    }
    write_list(dirs, &list)
}

/// Takes an imported model out of the user list and deletes its file.
pub fn forget(dirs: &Dirs, m: &Model) -> Result<(), String> {
    crate::remove_model(dirs, m)?;
    let mut list = read_list(dirs)?;
    list.retain(|v| v["id"] != m.id.as_str());
    write_list(dirs, &list)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEL: &str = r#"
audio:
  chunk_size: 485100
  dim: 256
  hop_length: 441
  n_channels: 2
  sample_rate: 44100
model:
  dim: 384
  depth: 6
  stereo: true
  num_stems: 4
  time_transformer_depth: 1
  freq_transformer_depth: 1
  num_bands: 60
  dim_head: 64
  heads: 8
  attn_dropout: 0
  ff_dropout: 0
  flash_attn: True
  dim_freqs_in: 1025
  sample_rate: 44100
  stft_n_fft: 2048
  stft_hop_length: 441
  stft_win_length: 2048
  stft_normalized: False
  mask_estimator_depth: 2
  multi_stft_resolution_loss_weight: 1.0
  multi_stft_resolutions_window_sizes: !!python/tuple
  - 4096
  - 2048
training:
  batch_size: 1
  instruments:
  - soprano
  - alto
  - tenor
  - bass
  target_instrument: null
inference:
  batch_size: 1
  num_overlap: 4
"#;

    const BS: &str = r#"
audio:
  chunk_size: 588800
  sample_rate: 44100
model:
  dim: 512
  depth: 12
  freqs_per_bands: !!python/tuple
  - 2
  - 2
  - 4
  - 12
  - 48
  - 128
  dim_head: 64
  heads: 8
  stft_n_fft: 2048
  stft_hop_length: 512
training:
  instruments: ['vocals', 'other']
  target_instrument: vocals
"#;

    #[test]
    fn a_mel_band_settings_file_gives_one_result_per_part() {
        let d = read_config(MEL).unwrap();
        assert_eq!(d.kind(), "Mel-Band Roformer");
        assert_eq!(
            d.spec,
            json!({"arch": "mel", "num_bands": 60, "sample_rate": 44100, "n_fft": 2048, "hop": 441,
                   "win": 2048, "heads": 8, "dim_head": 64, "chunk_size": 485100, "num_overlap": 4})
        );
        assert_eq!(d.target, None);
        assert_eq!(d.outputs(), vec!["Soprano", "Alto", "Tenor", "Bass"]);
        let m = entry(&d, "custom-choir", " Choir ", "Vocals", &["".into(), "Alto 1".into()], "ab", 9);
        assert!(m.custom);
        assert_eq!(m.name, "Choir");
        assert_eq!(m.output_names(), vec!["Soprano", "Alto 1", "Tenor", "Bass"]);
    }

    #[test]
    fn a_bs_settings_file_with_a_target_gives_it_and_the_rest() {
        let d = read_config(BS).unwrap();
        assert_eq!(d.kind(), "BS-Roformer");
        assert_eq!(d.spec["freqs_per_bands"], json!([2, 2, 4, 12, 48, 128]));
        assert_eq!(d.spec["hop"], 512);
        assert_eq!(d.spec["win"], 2048);
        assert_eq!(d.spec["num_overlap"], 2);
        assert_eq!(d.outputs(), vec!["Vocals", "Other"]);
        let m = entry(&d, "custom-v", "V", "Vocals", &[], "ab", 9);
        assert!(m.native());
        assert_eq!(m.output_names(), vec!["Vocals", "Other"]);
    }

    #[test]
    fn other_kinds_and_unreadable_files_are_refused_with_a_reason() {
        assert!(read_config("model:\n  dim: 4\ntraining:\n  instruments: [a, b]\n").unwrap_err().contains("Roformer"));
        assert!(read_config("audio:\n  chunk_size: 4\n").unwrap_err().contains("model section"));
        assert!(read_config("model: [").is_err());
        assert!(read_config("model:\n  num_bands: 60\n").unwrap_err().contains("separates"));
    }

    #[test]
    fn ids_are_unique_and_plain() {
        let d = read_config(BS).unwrap();
        let taken = vec![entry(&d, "custom-my-choir", "x", "Vocals", &[], "", 0)];
        assert_eq!(new_id("My Choir!", &[]), "custom-my-choir");
        assert_eq!(new_id("My Choir!", &taken), "custom-my-choir-2");
        assert_eq!(new_id("★", &[]), "custom-model");
    }

    #[test]
    fn an_import_copies_the_file_lists_it_and_forget_takes_both_away() {
        let root = std::env::temp_dir().join(format!("af2-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dirs = Dirs { own: root.join("separation"), legacy: None };
        let src = root.join("my.ckpt");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&src, b"weights").unwrap();
        let d = read_config(MEL).unwrap();
        let m = entry(&d, "custom-choir", "Choir", "Vocals", &[], "", 0);
        let m = import(&dirs, &src, m).unwrap();
        assert_eq!(m.bytes, 7);
        assert_eq!(m.sha256, crate::sha256_file(&src).unwrap());
        assert!(dirs.model(&m).is_some());
        let listed = crate::catalog(&dirs);
        let got = listed.iter().find(|x| x.id == "custom-choir").unwrap();
        assert_eq!(got, &m);
        forget(&dirs, &m).unwrap();
        assert!(dirs.model(&m).is_none());
        assert!(!crate::catalog(&dirs).iter().any(|x| x.id == "custom-choir"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
