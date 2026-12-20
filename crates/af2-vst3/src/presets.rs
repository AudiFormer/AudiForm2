// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! `.vstpreset` files, shared with every VST3 host.
//!
//! The file: `VST3`, an `i32` version (1), the class id as 32 ASCII hex
//! digits, the `i64` offset of the chunk list, the chunks, then the list:
//! `List`, an `i32` count and per chunk a 4-byte id, an `i64` offset and an
//! `i64` size. `Comp` is the component's settings, `Cont` the
//! controller's.

use std::path::{Path, PathBuf};

use crate::protocol::{cid_other_order, join_state, split_state};

/// Where presets live: the user's folder first, then the shared one.
pub fn folders() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if cfg!(windows) {
        if let Some(h) = std::env::var_os("USERPROFILE") {
            out.push(PathBuf::from(h).join("Documents").join("VST3 Presets"));
        }
        if let Some(p) = std::env::var_os("PROGRAMDATA") {
            out.push(PathBuf::from(p).join("VST3 Presets"));
        }
    } else if cfg!(target_os = "macos") {
        if let Some(h) = std::env::var_os("HOME") {
            out.push(PathBuf::from(h).join("Library/Audio/Presets"));
        }
        out.push(PathBuf::from("/Library/Audio/Presets"));
    } else {
        if let Some(h) = std::env::var_os("HOME") {
            out.push(PathBuf::from(h).join(".vst3/presets"));
        }
        out.push(PathBuf::from("/usr/share/vst3/presets"));
        out.push(PathBuf::from("/usr/local/share/vst3/presets"));
        if std::env::var_os("FLATPAK_ID").is_some() {
            out.push(PathBuf::from("/run/host/usr/share/vst3/presets"));
            out.push(PathBuf::from("/run/host/usr/local/share/vst3/presets"));
        }
    }
    out
}

/// Where a new preset of a plug-in is saved.
pub fn user_folder(vendor: &str, name: &str) -> Option<PathBuf> {
    let clean = |s: &str| -> String {
        s.chars()
            .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
            .collect::<String>()
            .trim()
            .to_string()
    };
    folders()
        .into_iter()
        .next()
        .map(|f| f.join(clean(vendor)).join(clean(name)))
}

fn i32_at(b: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn i64_at(b: &[u8], at: usize) -> Option<i64> {
    Some(i64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// The class id and settings blob (see [`join_state`]) in a preset file's
/// bytes.
pub fn parse(b: &[u8]) -> Result<(String, Vec<u8>), String> {
    let bad = || "This is not a VST3 preset.".to_string();
    if b.get(..4) != Some(b"VST3") {
        return Err(bad());
    }
    let cid = std::str::from_utf8(b.get(8..40).ok_or_else(bad)?)
        .map_err(|_| bad())?
        .to_ascii_uppercase();
    let list = usize::try_from(i64_at(b, 40).ok_or_else(bad)?).map_err(|_| bad())?;
    if b.get(list..list + 4) != Some(b"List") {
        return Err(bad());
    }
    let n = i32_at(b, list + 4).ok_or_else(bad)?.max(0) as usize;
    let (mut comp, mut ctrl): (&[u8], &[u8]) = (&[], &[]);
    for k in 0..n {
        let at = list + 8 + k * 20;
        let id = b.get(at..at + 4).ok_or_else(bad)?;
        let off = usize::try_from(i64_at(b, at + 4).ok_or_else(bad)?).map_err(|_| bad())?;
        let size = usize::try_from(i64_at(b, at + 12).ok_or_else(bad)?).map_err(|_| bad())?;
        let data = b
            .get(off..off.checked_add(size).ok_or_else(bad)?)
            .ok_or_else(bad)?;
        match id {
            b"Comp" => comp = data,
            b"Cont" => ctrl = data,
            _ => {}
        }
    }
    Ok((cid, join_state(comp, ctrl)))
}

/// A preset file's bytes for plug-in `cid` with settings `blob`.
pub fn build(cid: &str, blob: &[u8]) -> Vec<u8> {
    let (comp, ctrl) = split_state(blob).unwrap_or((blob, &[]));
    let mut out = Vec::new();
    out.extend_from_slice(b"VST3");
    out.extend_from_slice(&1i32.to_le_bytes());
    let mut id = cid.as_bytes().to_vec();
    id.resize(32, b'0');
    out.extend_from_slice(&id);
    let head = out.len() + 8;
    let list = head + comp.len() + ctrl.len();
    out.extend_from_slice(&(list as i64).to_le_bytes());
    out.extend_from_slice(comp);
    out.extend_from_slice(ctrl);
    let chunks: Vec<(&[u8; 4], usize, usize)> = {
        let mut v = vec![(b"Comp", head, comp.len())];
        if !ctrl.is_empty() {
            v.push((b"Cont", head + comp.len(), ctrl.len()));
        }
        v
    };
    out.extend_from_slice(b"List");
    out.extend_from_slice(&(chunks.len() as i32).to_le_bytes());
    for (id, off, size) in chunks {
        out.extend_from_slice(id);
        out.extend_from_slice(&(off as i64).to_le_bytes());
        out.extend_from_slice(&(size as i64).to_le_bytes());
    }
    out
}

/// Reads a preset file: (class id, settings blob).
pub fn read(path: &Path) -> Result<(String, Vec<u8>), String> {
    let b = std::fs::read(path).map_err(|e| e.to_string())?;
    parse(&b)
}

pub fn save(path: &Path, cid: &str, blob: &[u8]) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, build(cid, blob)).map_err(|e| e.to_string())
}

/// Whether a preset's class id is plug-in `cid` (either byte order).
pub fn matches(preset_cid: &str, cid: &str) -> bool {
    preset_cid.eq_ignore_ascii_case(cid)
        || cid_other_order(cid).is_some_and(|o| o.eq_ignore_ascii_case(preset_cid))
}

/// Every preset of plug-in `cid` in the preset folders (five levels
/// deep), sorted by name.
pub fn list(cid: &str) -> Vec<PathBuf> {
    fn walk(d: &Path, depth: usize, cid: &str, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if depth > 0 {
                    walk(&p, depth - 1, cid, out);
                }
            } else if p
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("vstpreset"))
            {
                // Only the header is needed to tell whose it is.
                let ok = std::fs::File::open(&p).ok().and_then(|mut f| {
                    use std::io::Read;
                    let mut head = [0u8; 40];
                    f.read_exact(&mut head).ok()?;
                    let id = std::str::from_utf8(&head[8..40]).ok()?.to_string();
                    Some(&head[..4] == b"VST3" && matches(&id, cid))
                });
                if ok == Some(true) {
                    out.push(p);
                }
            }
        }
    }
    let mut out = Vec::new();
    for f in folders() {
        walk(&f, 5, cid, &mut out);
    }
    out.sort_by_key(|p| {
        p.file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    });
    out
}

// ---- Every format ----------------------------------------------------------

/// Whose presets, in which files: `.vstpreset` for VST3, the `.fxp` and
/// `.fxb` files every VST 2 host reads, and AudiForm's own `.af2preset`
/// for CLAP (CLAP has no preset file of its own).
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// The class id, 32 hex digits.
    Vst3(String),
    /// AudiForm's id for it and the plug-in's own 4-character id.
    Vst2 { cid: String, id: i32 },
    /// AudiForm's id for it.
    Clap(String),
}

const AF2_MAGIC: &[u8; 4] = b"AF2P";

fn be32(b: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Settings blob of a VST 2 plug-in (the host's format, see
/// `host::vst2::parse_state`) from `.fxp`/`.fxb` bytes, if `id`'s.
fn vst2_from_fx(b: &[u8], id: i32) -> Result<Vec<u8>, String> {
    let bad = || "This is not a VST 2 preset or bank.".to_string();
    if b.get(..4) != Some(b"CcnK") {
        return Err(bad());
    }
    let magic = b.get(8..12).ok_or_else(bad)?;
    if be32(b, 16).ok_or_else(bad)? != id {
        return Err("it is for another plug-in".into());
    }
    let mut out = Vec::new();
    match magic {
        // One program's values.
        b"FxCk" => {
            let n = be32(b, 24).ok_or_else(bad)?.max(0) as usize;
            let raw = b.get(56..56 + n * 4).ok_or_else(bad)?;
            out.extend_from_slice(b"V2PM");
            out.extend_from_slice(&u32::MAX.to_le_bytes());
            out.extend_from_slice(&(n as u32).to_le_bytes());
            for c in raw.chunks_exact(4) {
                let v = f32::from_be_bytes(c.try_into().unwrap());
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        // One program's chunk.
        b"FPCh" => {
            let n = be32(b, 56).ok_or_else(bad)?.max(0) as usize;
            out.extend_from_slice(b"V2PC");
            out.extend_from_slice(b.get(60..60 + n).ok_or_else(bad)?);
        }
        // The whole bank's chunk (version 2 names the program on).
        b"FBCh" => {
            let version = be32(b, 12).ok_or_else(bad)?;
            let program = if version >= 2 { be32(b, 28).ok_or_else(bad)?.max(0) } else { 0 };
            let n = be32(b, 156).ok_or_else(bad)?.max(0) as usize;
            out.extend_from_slice(b"V2CK");
            out.extend_from_slice(&(program as u32).to_le_bytes());
            out.extend_from_slice(b.get(160..160 + n).ok_or_else(bad)?);
        }
        b"FxBk" => return Err("banks of separate programs can't be loaded yet".into()),
        _ => return Err(bad()),
    }
    Ok(out)
}

/// `.fxb` (a chunk) or `.fxp` (values) bytes for a VST 2 settings blob,
/// and which of the two it is.
fn vst2_to_fx(blob: &[u8], id: i32) -> Result<(Vec<u8>, &'static str), String> {
    let le = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(blob.get(at..at + 4)?.try_into().ok()?))
    };
    let bad = || "The settings are damaged.".to_string();
    let mut out = Vec::new();
    out.extend_from_slice(b"CcnK");
    out.extend_from_slice(&0i32.to_be_bytes()); // size, filled in below
    let ext = match blob.get(..4) {
        Some(b"V2PM") => {
            let n = le(8).ok_or_else(bad)? as usize;
            let raw = blob.get(12..12 + n * 4).ok_or_else(bad)?;
            out.extend_from_slice(b"FxCk");
            out.extend_from_slice(&1i32.to_be_bytes());
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&1i32.to_be_bytes());
            out.extend_from_slice(&(n as i32).to_be_bytes());
            out.extend_from_slice(&[0u8; 28]);
            for c in raw.chunks_exact(4) {
                let v = f32::from_le_bytes(c.try_into().unwrap());
                out.extend_from_slice(&v.to_be_bytes());
            }
            "fxp"
        }
        Some(b"V2PC") => {
            let chunk = &blob[4..];
            out.extend_from_slice(b"FPCh");
            out.extend_from_slice(&1i32.to_be_bytes());
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&1i32.to_be_bytes());
            out.extend_from_slice(&0i32.to_be_bytes());
            out.extend_from_slice(&[0u8; 28]);
            out.extend_from_slice(&(chunk.len() as i32).to_be_bytes());
            out.extend_from_slice(chunk);
            "fxp"
        }
        _ => {
            // A bank chunk (ours, or a bare one from another host).
            let (program, chunk) = match blob.get(..4) {
                Some(b"V2CK") => (le(4).ok_or_else(bad)?, blob.get(8..).ok_or_else(bad)?),
                _ => (0, blob),
            };
            out.extend_from_slice(b"FBCh");
            out.extend_from_slice(&2i32.to_be_bytes());
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(&1i32.to_be_bytes());
            out.extend_from_slice(&1i32.to_be_bytes());
            let mut future = [0u8; 128];
            future[..4].copy_from_slice(&(program as i32).to_be_bytes());
            out.extend_from_slice(&future);
            out.extend_from_slice(&(chunk.len() as i32).to_be_bytes());
            out.extend_from_slice(chunk);
            "fxb"
        }
    };
    let size = (out.len() - 8) as i32;
    out[4..8].copy_from_slice(&size.to_be_bytes());
    Ok((out, ext))
}

impl Kind {
    /// The kind for AudiForm's id of a plug-in.
    pub fn of(cid: &str) -> Kind {
        if crate::vst2::is_vst2_cid(cid) {
            let id = u32::from_str_radix(&cid[8..16], 16).unwrap_or(0) as i32;
            Kind::Vst2 {
                cid: cid.to_ascii_uppercase(),
                id,
            }
        } else if crate::clap::is_clap_cid(cid) {
            Kind::Clap(cid.to_ascii_uppercase())
        } else {
            Kind::Vst3(cid.to_string())
        }
    }

    /// Its file extensions, the one new presets get first.
    pub fn exts(&self) -> &'static [&'static str] {
        match self {
            Kind::Vst3(_) => &["vstpreset"],
            Kind::Vst2 { .. } => &["fxb", "fxp"],
            Kind::Clap(_) => &["af2preset"],
        }
    }

    /// What the file dialogs call its files.
    pub fn label(&self) -> &'static str {
        match self {
            Kind::Vst3(_) => "VST3 preset",
            Kind::Vst2 { .. } => "VST 2 preset or bank",
            Kind::Clap(_) => "AudiForm 2 preset",
        }
    }

    /// Where its presets are looked for, the user's folder first.
    pub fn folders(&self) -> Vec<PathBuf> {
        match self {
            Kind::Vst3(_) => folders(),
            _ => own_folder().into_iter().collect(),
        }
    }

    /// Where a new preset of plug-in `name` by `vendor` is saved.
    pub fn user_folder(&self, vendor: &str, name: &str) -> Option<PathBuf> {
        let clean = |s: &str| -> String {
            s.chars()
                .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
                .collect::<String>()
                .trim()
                .to_string()
        };
        self.folders()
            .into_iter()
            .next()
            .map(|f| f.join(clean(vendor)).join(clean(name)))
    }

    /// Whether the file at `p` is one of this plug-in's presets (only its
    /// head is read).
    fn owns(&self, p: &Path) -> bool {
        let ext = p
            .extension()
            .map(|x| x.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if !self.exts().contains(&ext.as_str()) {
            return false;
        }
        let head = std::fs::File::open(p).ok().and_then(|mut f| {
            use std::io::Read;
            let mut head = vec![0u8; 512];
            let n = f.read(&mut head).ok()?;
            head.truncate(n);
            Some(head)
        });
        let Some(h) = head else { return false };
        match self {
            Kind::Vst3(cid) => {
                h.get(..4) == Some(b"VST3")
                    && h.get(8..40)
                        .and_then(|b| std::str::from_utf8(b).ok())
                        .is_some_and(|id| matches(id, cid))
            }
            Kind::Vst2 { id, .. } => h.get(..4) == Some(b"CcnK") && be32(&h, 16) == Some(*id),
            Kind::Clap(cid) => af2_id(&h).is_some_and(|(id, _)| id.eq_ignore_ascii_case(cid)),
        }
    }

    /// Its presets in folder `d` (five levels deep).
    pub fn list_in(&self, d: &Path) -> Vec<PathBuf> {
        fn walk(k: &Kind, d: &Path, depth: usize, out: &mut Vec<PathBuf>) {
            let Ok(rd) = std::fs::read_dir(d) else {
                return;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if depth > 0 {
                        walk(k, &p, depth - 1, out);
                    }
                } else if k.owns(&p) {
                    out.push(p);
                }
            }
        }
        let mut out = Vec::new();
        walk(self, d, 5, &mut out);
        out
    }

    /// Every one of its presets in its folders (five levels deep), sorted
    /// by name.
    pub fn list(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for f in self.folders() {
            out.extend(self.list_in(&f));
        }
        out.sort_by_key(|p| {
            p.file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        });
        out
    }

    /// The settings blob in a preset file, if it is this plug-in's.
    pub fn read(&self, path: &Path) -> Result<Vec<u8>, String> {
        let b = std::fs::read(path).map_err(|e| e.to_string())?;
        match self {
            Kind::Vst3(cid) => {
                let (pcid, blob) = parse(&b)?;
                if !matches(&pcid, cid) {
                    return Err("it is for another plug-in".into());
                }
                Ok(blob)
            }
            Kind::Vst2 { id, .. } => vst2_from_fx(&b, *id),
            Kind::Clap(cid) => match af2_id(&b) {
                Some((pid, at)) if pid.eq_ignore_ascii_case(cid) => Ok(b[at..].to_vec()),
                Some(_) => Err("it is for another plug-in".into()),
                None => Err("This is not an AudiForm 2 preset.".into()),
            },
        }
    }

    /// Saves settings `blob` at `path`; a VST 2 one may get the other
    /// extension (`.fxb` for a chunk, `.fxp` for values). Gives where it
    /// went.
    pub fn save(&self, path: &Path, blob: &[u8]) -> Result<PathBuf, String> {
        let (bytes, path) = match self {
            Kind::Vst3(cid) => (build(cid, blob), path.to_path_buf()),
            Kind::Vst2 { id, .. } => {
                let (bytes, ext) = vst2_to_fx(blob, *id)?;
                (bytes, path.with_extension(ext))
            }
            Kind::Clap(cid) => {
                let mut out = AF2_MAGIC.to_vec();
                out.extend_from_slice(&1u32.to_le_bytes());
                out.extend_from_slice(&(cid.len() as u32).to_le_bytes());
                out.extend_from_slice(cid.as_bytes());
                out.extend_from_slice(blob);
                (out, path.to_path_buf())
            }
        };
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
        Ok(path)
    }
}

/// An `.af2preset`'s plug-in id and where its settings start.
fn af2_id(b: &[u8]) -> Option<(&str, usize)> {
    if b.get(..4)? != AF2_MAGIC {
        return None;
    }
    let n = u32::from_le_bytes(b.get(8..12)?.try_into().ok()?) as usize;
    let id = std::str::from_utf8(b.get(12..12 + n)?).ok()?;
    Some((id, 12 + n))
}

/// AudiForm's own preset folder (VST 2 and CLAP presets).
pub fn own_folder() -> Option<PathBuf> {
    let home = if cfg!(windows) {
        std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Documents"))
    } else {
        std::env::var_os("HOME").map(PathBuf::from)
    }?;
    Some(home.join("AudiForm 2 Presets"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vst2_presets_round_trip_as_fxp_and_fxb() {
        let k = Kind::Vst2 { cid: crate::vst2::cid_for(0x41426364, "X"), id: 0x41426364 };
        assert_eq!(Kind::of(&crate::vst2::cid_for(0x41426364, "X")), k);
        let dir = std::env::temp_dir().join(format!("af2-presets-{}", std::process::id()));
        // A chunk goes in a bank.
        let mut chunk = b"V2CK".to_vec();
        chunk.extend_from_slice(&3u32.to_le_bytes());
        chunk.extend_from_slice(b"opaque");
        let p = k.save(&dir.join("A.fxp"), &chunk).unwrap();
        assert_eq!(p.extension().unwrap(), "fxb");
        assert_eq!(k.read(&p).unwrap(), chunk);
        // Values go in a program, which keeps the program on.
        let mut vals = b"V2PM".to_vec();
        vals.extend_from_slice(&u32::MAX.to_le_bytes());
        vals.extend_from_slice(&2u32.to_le_bytes());
        vals.extend_from_slice(&0.25f32.to_le_bytes());
        vals.extend_from_slice(&0.75f32.to_le_bytes());
        let q = k.save(&dir.join("B.fxb"), &vals).unwrap();
        assert_eq!(q.extension().unwrap(), "fxp");
        assert_eq!(k.read(&q).unwrap(), vals);
        let other = Kind::Vst2 { cid: String::new(), id: 7 };
        assert!(other.read(&p).is_err());
        assert!(k.owns(&p) && k.owns(&q) && !other.owns(&p));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clap_presets_round_trip() {
        let cid = crate::clap::cid_for("com.example.thing");
        let k = Kind::of(&cid);
        assert!(matches!(k, Kind::Clap(_)));
        let dir = std::env::temp_dir().join(format!("af2-clap-presets-{}", std::process::id()));
        let p = k.save(&dir.join("C.af2preset"), b"state bytes").unwrap();
        assert_eq!(k.read(&p).unwrap(), b"state bytes");
        assert!(k.owns(&p));
        assert!(Kind::of(&crate::clap::cid_for("other")).read(&p).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn presets_round_trip_and_match_either_byte_order() {
        let cid = "0123456789ABCDEF0011223344556677";
        let blob = join_state(b"component part", b"ctrl");
        let bytes = build(cid, &blob);
        assert_eq!(&bytes[..4], b"VST3");
        let (id, back) = parse(&bytes).unwrap();
        assert_eq!(id, cid);
        assert_eq!(back, blob);
        // No controller part: no Cont chunk, and it reads back empty.
        let solo = join_state(b"only", b"");
        assert_eq!(parse(&build(cid, &solo)).unwrap().1, solo);
        assert!(matches(&cid_other_order(cid).unwrap(), cid));
        assert!(!matches("FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF", cid));
        assert!(parse(b"nope").is_err());
        let mut cut = bytes.clone();
        cut.truncate(50);
        assert!(parse(&cut).is_err());
        let dir = std::env::temp_dir().join(format!("af2-preset-{}", std::process::id()));
        let p = dir.join("x.vstpreset");
        save(&p, cid, &blob).unwrap();
        assert_eq!(read(&p).unwrap(), (cid.to_string(), blob));
        let _ = std::fs::remove_dir_all(dir);
    }
}
