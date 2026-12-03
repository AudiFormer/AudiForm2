// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! One-file sessions (`.audpack`): the session and its audio in a single
//! file.
//!
//! A pack is a zip whose first member is `mimetype`, stored uncompressed,
//! holding [`MIME`] (the way OpenDocument files mark themselves), so the
//! file names its own kind in its first bytes. Then `pack.json` (what made
//! it, the format version), `session.audfrm` (the session document, the
//! same JSON an `.audfrm` holds, its media paths naming members), and the
//! audio under `Audio/`, each file stored as it is (FLAC and WAV, MP3 and
//! the rest are not compressed again, so saving is a copy, not an encode).
//!
//! Audiform 1 never sees one as a session: the extension is not one it
//! opens, and if a pack is renamed to `.audfrm` it is not text, so its
//! JSON reader stops at the first byte.
//!
//! Writing goes to `<name>.audpack.part` beside the file, is flushed to
//! disk, then renamed over the old file: a save cut short leaves the last
//! good file as it was.
//!
//! Backups of a pack keep only its session part (see
//! `sessions::back_up_pack`): the audio members are found again by their
//! [`Entry`] (name, the zip's own CRC-32 and size), read from the
//! central directory without touching the audio.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const EXT: &str = "audpack";
pub const MIME: &str = "application/x-audiform-session-pack";
const MIMETYPE: &str = "mimetype";
const MANIFEST: &str = "pack.json";
pub const SESSION: &str = "session.audfrm";
const FORMAT: &str = "audiform-session-pack";
const VERSION: u64 = 1;

/// The file's extension says it is a one-file session.
pub fn is_pack_path(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXT))
}

/// A file to put in the pack, under `name` (forward slashes, relative).
#[derive(Debug, Clone)]
pub struct Member {
    pub name: String,
    pub src: PathBuf,
}

/// An audio member as the zip's central directory lists it: its name,
/// CRC-32 and size. The CRC and size name the audio itself, in any pack
/// (a file edited in place under the same name is other audio).
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    pub name: String,
    pub crc32: u32,
    pub size: u64,
}

impl Entry {
    /// The same audio (whatever its name).
    pub fn same_audio(&self, o: &Entry) -> bool {
        self.crc32 == o.crc32 && self.size == o.size
    }
}

/// What a pack holds besides its audio, and the audio's entries.
#[derive(Debug, Clone)]
pub struct Index {
    pub session: String,
    pub manifest: String,
    pub members: Vec<Entry>,
}

/// A member name that stays inside the pack.
pub(crate) fn safe_name(n: &str) -> bool {
    !n.is_empty()
        && !n.starts_with('/')
        && !n.contains('\\')
        && !n.contains(':')
        && n.split('/').all(|p| !p.is_empty() && p != "." && p != "..")
        && n != MIMETYPE
        && n != MANIFEST
        && n != SESSION
}

/// Writes a pack to `path`: the session document and `members`, through a
/// temporary file renamed into place once it is all on disk. Returns the
/// pack's size.
#[cfg(test)]
pub fn write(path: &Path, session_json: &str, members: &[Member]) -> Result<u64, String> {
    write_then(path, session_json, members, |_| {})
}

/// [`write`], calling `before_replace` with the new file (still under
/// its temporary name) once it is all on disk and before it replaces the
/// old one, so both can be read then.
pub fn write_then(
    path: &Path,
    session_json: &str,
    members: &[Member],
    before_replace: impl FnOnce(&Path),
) -> Result<u64, String> {
    let mut part = path.file_name().unwrap_or_default().to_os_string();
    part.push(".part");
    let tmp = path.with_file_name(part);
    let r = write_to(&tmp, session_json, members).and_then(|_| {
        before_replace(&tmp);
        std::fs::rename(&tmp, path).map_err(|e| format!("Could not save {}: {e}", path.display()))
    });
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r?;
    Ok(std::fs::metadata(path).map(|m| m.len()).unwrap_or(0))
}

fn write_to(tmp: &Path, session_json: &str, members: &[Member]) -> Result<(), String> {
    let err = |e: &dyn std::fmt::Display| format!("Could not save {}: {e}", tmp.display());
    let f = std::fs::File::create(tmp).map_err(|e| err(&e))?;
    let mut z = zip::ZipWriter::new(std::io::BufWriter::new(f));
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let big = stored.large_file(true);
    let deflate = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    z.start_file(MIMETYPE, stored).map_err(|e| err(&e))?;
    z.write_all(MIME.as_bytes()).map_err(|e| err(&e))?;
    let manifest = serde_json::json!({
        "format": FORMAT,
        "version": VERSION,
        "session": SESSION,
        "made_by": format!("AudiForm 2 {}", env!("CARGO_PKG_VERSION")),
    });
    z.start_file(MANIFEST, deflate).map_err(|e| err(&e))?;
    z.write_all(
        serde_json::to_string_pretty(&manifest)
            .unwrap_or_default()
            .as_bytes(),
    )
    .map_err(|e| err(&e))?;
    z.start_file(SESSION, deflate.large_file(true))
        .map_err(|e| err(&e))?;
    z.write_all(session_json.as_bytes()).map_err(|e| err(&e))?;
    let mut seen = std::collections::HashSet::new();
    for m in members {
        if !safe_name(&m.name) {
            return Err(format!("Could not save: {} is not a usable name.", m.name));
        }
        if !seen.insert(m.name.to_ascii_lowercase()) {
            continue;
        }
        let mut src = std::fs::File::open(&m.src)
            .map_err(|e| format!("Could not read {}: {e}", m.src.display()))?;
        z.start_file(m.name.as_str(), big).map_err(|e| err(&e))?;
        std::io::copy(&mut src, &mut z).map_err(|e| err(&e))?;
    }
    let w = z.finish().map_err(|e| err(&e))?;
    let f = w.into_inner().map_err(|e| err(e.error()))?;
    f.sync_all().map_err(|e| err(&e))?;
    Ok(())
}

/// The file is a pack (by its contents, whatever its name).
#[cfg(test)]
pub fn is_pack_file(path: &Path) -> bool {
    let Ok(f) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(mut z) = zip::ZipArchive::new(f) else {
        return false;
    };
    let mut s = String::new();
    z.by_name(MIMETYPE)
        .ok()
        .and_then(|mut e| e.read_to_string(&mut s).ok())
        .is_some()
        && s == MIME
}

fn open_checked(path: &Path) -> Result<zip::ZipArchive<std::fs::File>, String> {
    let name = path.display();
    let f = std::fs::File::open(path).map_err(|e| format!("Could not open {name}: {e}"))?;
    let not = || format!("{name} isn't an AudiForm one-file session.");
    let mut z = zip::ZipArchive::new(f).map_err(|_| not())?;
    let mut mime = String::new();
    z.by_name(MIMETYPE)
        .map_err(|_| not())?
        .read_to_string(&mut mime)
        .map_err(|_| not())?;
    if mime != MIME {
        return Err(not());
    }
    Ok(z)
}

/// The pack's session document, `pack.json`, and its audio's entries,
/// read without unpacking any audio.
pub fn read_index(path: &Path) -> Result<Index, String> {
    let name = path.display();
    let mut z = open_checked(path)?;
    let mut manifest = String::new();
    if let Ok(mut e) = z.by_name(MANIFEST) {
        let _ = e.read_to_string(&mut manifest);
    }
    let mut session = String::new();
    z.by_name(SESSION)
        .map_err(|_| format!("{name} has no session in it."))?
        .read_to_string(&mut session)
        .map_err(|e| format!("Could not read {name}: {e}"))?;
    let mut members = Vec::new();
    for i in 0..z.len() {
        let e = z
            .by_index_raw(i)
            .map_err(|e| format!("Could not read {name}: {e}"))?;
        let n = e.name();
        if n == MIMETYPE || n == MANIFEST || n == SESSION || e.is_dir() {
            continue;
        }
        members.push(Entry {
            name: n.to_string(),
            crc32: e.crc32(),
            size: e.size(),
        });
    }
    Ok(Index {
        session,
        manifest,
        members,
    })
}

/// Copies member `member` of the pack out to the file `to`.
pub fn extract(path: &Path, member: &str, to: &Path) -> Result<(), String> {
    let name = path.display();
    let mut z = open_checked(path)?;
    let mut e = z
        .by_name(member)
        .map_err(|e| format!("Could not read {member} in {name}: {e}"))?;
    if let Some(p) = to.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("Could not write {}: {e}", to.display()))?;
    }
    let mut part = to.file_name().unwrap_or_default().to_os_string();
    part.push(".part");
    let tmp = to.with_file_name(part);
    let r = std::fs::File::create(&tmp)
        .and_then(|mut out| std::io::copy(&mut e, &mut out).map(|_| ()))
        .and_then(|_| std::fs::rename(&tmp, to))
        .map_err(|e| format!("Could not write {}: {e}", to.display()));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// Unpacks a pack's audio into `into` (which should be empty) and returns
/// the session document's text. Member paths never leave `into`.
pub fn read(path: &Path, into: &Path) -> Result<String, String> {
    let name = path.display();
    let f = std::fs::File::open(path).map_err(|e| format!("Could not open {name}: {e}"))?;
    let not = || format!("{name} isn't an AudiForm one-file session.");
    let mut z = zip::ZipArchive::new(f).map_err(|_| not())?;
    let mut mime = String::new();
    z.by_name(MIMETYPE)
        .map_err(|_| not())?
        .read_to_string(&mut mime)
        .map_err(|_| not())?;
    if mime != MIME {
        return Err(not());
    }
    let mut m = String::new();
    if let Ok(mut e) = z.by_name(MANIFEST) {
        let _ = e.read_to_string(&mut m);
    }
    let manifest: serde_json::Value = serde_json::from_str(&m).unwrap_or_default();
    if manifest["version"].as_u64().unwrap_or(1) > VERSION {
        return Err(format!(
            "{name} was saved by a newer AudiForm 2: update to open it."
        ));
    }
    let mut text = String::new();
    z.by_name(SESSION)
        .map_err(|_| format!("{name} has no session in it."))?
        .read_to_string(&mut text)
        .map_err(|e| format!("Could not read {name}: {e}"))?;
    std::fs::create_dir_all(into).map_err(|e| format!("Could not unpack {name}: {e}"))?;
    for i in 0..z.len() {
        let mut e = z
            .by_index(i)
            .map_err(|e| format!("Could not read {name}: {e}"))?;
        let n = e.name().to_string();
        if n == MIMETYPE || n == MANIFEST || n == SESSION || e.is_dir() {
            continue;
        }
        let Some(rel) = e.enclosed_name() else {
            continue;
        };
        let to = into.join(rel);
        if let Some(p) = to.parent() {
            std::fs::create_dir_all(p).map_err(|e| format!("Could not unpack {name}: {e}"))?;
        }
        let mut out =
            std::fs::File::create(&to).map_err(|e| format!("Could not unpack {name}: {e}"))?;
        std::io::copy(&mut e, &mut out).map_err(|e| format!("Could not unpack {name}: {e}"))?;
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(t: &str) -> PathBuf {
        let d = std::env::temp_dir()
            .join("af2-pack-tests")
            .join(format!("{t}-{}", crate::sessions::new_key()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_pack_marks_itself_and_round_trips() {
        let d = dir("round");
        let a = d.join("a.flac");
        std::fs::write(&a, b"fLaC pretend").unwrap();
        let p = d.join("Show.audpack");
        write(
            &p,
            "{\"format\":\"x\"}\n",
            &[Member {
                name: "Audio/a.flac".into(),
                src: a.clone(),
            }],
        )
        .unwrap();
        // The signature in the first bytes: a zip whose first member is
        // the stored `mimetype`.
        let bytes = std::fs::read(&p).unwrap();
        assert_eq!(&bytes[..4], b"PK\x03\x04");
        assert_eq!(&bytes[30..38], b"mimetype");
        assert!(
            std::str::from_utf8(&bytes).is_err(),
            "not text: no JSON reader takes it"
        );
        assert!(is_pack_file(&p));
        assert!(!is_pack_file(&a));
        let out = d.join("out");
        let text = read(&p, &out).unwrap();
        assert_eq!(text, "{\"format\":\"x\"}\n");
        assert_eq!(
            std::fs::read(out.join("Audio/a.flac")).unwrap(),
            b"fLaC pretend"
        );
        // Nothing left beside it.
        let names: Vec<String> = std::fs::read_dir(&d)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert!(!names.iter().any(|n| n.ends_with(".part")), "{names:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_failed_write_leaves_the_old_file_as_it_was() {
        let d = dir("crash");
        let p = d.join("Show.audpack");
        write(&p, "{\"v\":1}", &[]).unwrap();
        let before = std::fs::read(&p).unwrap();
        // A member that cannot be read stops the save part way through.
        let r = write(
            &p,
            "{\"v\":2}",
            &[Member {
                name: "Audio/gone.flac".into(),
                src: d.join("no such file.flac"),
            }],
        );
        assert!(r.is_err());
        assert_eq!(
            std::fs::read(&p).unwrap(),
            before,
            "the last good save stays"
        );
        assert!(
            !d.join("Show.audpack.part").exists(),
            "the half-written file is gone"
        );
        // A leftover from a save killed mid-write does not matter either.
        std::fs::write(d.join("Show.audpack.part"), b"half").unwrap();
        write(&p, "{\"v\":3}", &[]).unwrap();
        assert_eq!(read(&p, &d.join("o")).unwrap(), "{\"v\":3}");
        assert!(!d.join("Show.audpack.part").exists());
        // Names that would leave the pack are refused.
        assert!(!safe_name("../x.flac"));
        assert!(!safe_name("/x.flac"));
        assert!(!safe_name("C:/x.flac"));
        assert!(safe_name("Audio/x (2).flac"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn other_zips_and_json_are_not_packs() {
        let d = dir("other");
        let j = d.join("Show.audfrm");
        std::fs::write(&j, "{}").unwrap();
        assert!(read(&j, &d.join("o")).is_err());
        let z = d.join("x.audpack");
        {
            let f = std::fs::File::create(&z).unwrap();
            let mut w = zip::ZipWriter::new(f);
            w.start_file("mimetype", zip::write::SimpleFileOptions::default())
                .unwrap();
            w.write_all(b"application/zip").unwrap();
            w.finish().unwrap();
        }
        assert!(!is_pack_file(&z));
        assert!(read(&z, &d.join("o")).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
