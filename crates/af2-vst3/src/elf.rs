// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Linux plug-in libraries (ELF shared objects) read from the file without
//! loading them: which processor they are for and what they export. The
//! counterpart of the PE reading in [`crate::vst2`]; written from the
//! public ELF format description (the System V ABI and its processor
//! supplements).
//!
//! The scanner uses it to tell a VST 2 plug-in `.so` from the helper
//! libraries installed beside it, and to pass over Windows plug-ins and
//! plug-ins for another processor quietly instead of failing to load them.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// `e_machine` values.
pub const EM_386: u16 = 3;
pub const EM_X86_64: u16 = 62;
pub const EM_AARCH64: u16 = 183;

/// What an ELF file's headers say.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ElfInfo {
    /// A 64-bit file (`ELFCLASS64`).
    pub wide: bool,
    pub machine: u16,
    /// Names of the symbols it defines and lets others use (its dynamic
    /// symbol table: functions and data, global or weak).
    pub exports: Vec<String>,
}

/// The machine this build runs on.
pub fn host_machine() -> u16 {
    if cfg!(target_arch = "aarch64") {
        EM_AARCH64
    } else if cfg!(target_arch = "x86") {
        EM_386
    } else {
        EM_X86_64
    }
}

/// Starts with the ELF magic.
pub fn is_elf(path: &Path) -> bool {
    let mut b = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut b))
        .is_ok()
        && b == *b"\x7fELF"
}

/// The most of a symbol or string table read (a library exporting
/// everything it has can have a large one; plug-ins export a few names).
const TABLE_MAX: u64 = 64 << 20;

fn rd<R: Read + Seek>(f: &mut R, at: u64, n: u64) -> Option<Vec<u8>> {
    if n > TABLE_MAX {
        return None;
    }
    f.seek(SeekFrom::Start(at)).ok()?;
    let mut b = vec![0u8; n as usize];
    f.read_exact(&mut b).ok()?;
    Some(b)
}

/// Reads an ELF file's class, machine and exported names. None when it
/// is not an ELF file or its headers do not hold together.
pub fn read_elf<R: Read + Seek>(f: &mut R) -> Option<ElfInfo> {
    let id = rd(f, 0, 64)?;
    if &id[..4] != b"\x7fELF" {
        return None;
    }
    let wide = match id[4] {
        1 => false,
        2 => true,
        _ => return None,
    };
    let big = match id[5] {
        1 => false,
        2 => true,
        _ => return None,
    };
    let u16_at = |b: &[u8], at: usize| -> Option<u64> {
        let x: [u8; 2] = b.get(at..at + 2)?.try_into().ok()?;
        Some(u64::from(if big {
            u16::from_be_bytes(x)
        } else {
            u16::from_le_bytes(x)
        }))
    };
    let u32_at = |b: &[u8], at: usize| -> Option<u64> {
        let x: [u8; 4] = b.get(at..at + 4)?.try_into().ok()?;
        Some(u64::from(if big {
            u32::from_be_bytes(x)
        } else {
            u32::from_le_bytes(x)
        }))
    };
    let u64_at = |b: &[u8], at: usize| -> Option<u64> {
        let x: [u8; 8] = b.get(at..at + 8)?.try_into().ok()?;
        Some(if big {
            u64::from_be_bytes(x)
        } else {
            u64::from_le_bytes(x)
        })
    };
    let machine = u16_at(&id, 18)? as u16;
    let mut info = ElfInfo {
        wide,
        machine,
        exports: Vec::new(),
    };
    // The section headers: where, how big, how many.
    let (sh_off, sh_size, sh_num) = if wide {
        (u64_at(&id, 0x28)?, u16_at(&id, 0x3A)?, u16_at(&id, 0x3C)?)
    } else {
        (u32_at(&id, 0x20)?, u16_at(&id, 0x2E)?, u16_at(&id, 0x30)?)
    };
    let min_size = if wide { 64 } else { 40 };
    if sh_off == 0 || sh_num == 0 || sh_size < min_size {
        return Some(info);
    }
    let table = rd(f, sh_off, sh_size * sh_num)?;
    // One section header's fields: type, file offset, size, link, entry size.
    let section = |k: u64| -> Option<(u64, u64, u64, u64, u64)> {
        let s = (k * sh_size) as usize;
        let h = table.get(s..s + sh_size as usize)?;
        Some(if wide {
            (
                u32_at(h, 4)?,
                u64_at(h, 24)?,
                u64_at(h, 32)?,
                u32_at(h, 40)?,
                u64_at(h, 56)?,
            )
        } else {
            (
                u32_at(h, 4)?,
                u32_at(h, 16)?,
                u32_at(h, 20)?,
                u32_at(h, 24)?,
                u32_at(h, 36)?,
            )
        })
    };
    const SHT_DYNSYM: u64 = 11;
    let Some((_, sym_off, sym_size, link, ent)) =
        (0..sh_num).filter_map(section).find(|s| s.0 == SHT_DYNSYM)
    else {
        return Some(info);
    };
    let ent = match ent {
        0 if wide => 24,
        0 => 16,
        e => e,
    };
    if ent < if wide { 24 } else { 16 } {
        return Some(info);
    }
    let (_, str_off, str_size, _, _) = section(link)?;
    let syms = rd(f, sym_off, sym_size)?;
    let strs = rd(f, str_off, str_size)?;
    for k in 1..sym_size / ent {
        let s = (k * ent) as usize;
        let Some(sym) = syms.get(s..s + ent as usize) else {
            break;
        };
        // st_name, st_info, st_shndx; ELF32 and ELF64 order them apart.
        let (name, st_info, shndx) = if wide {
            (u32_at(sym, 0)?, sym[4], u16_at(sym, 6)?)
        } else {
            (u32_at(sym, 0)?, sym[12], u16_at(sym, 14)?)
        };
        let bind = st_info >> 4;
        let kind = st_info & 0xF;
        // Defined here (not SHN_UNDEF), global, weak or unique, and a
        // function or data (a CLAP entry is data).
        if shndx == 0 || !matches!(bind, 1 | 2 | 10) || !matches!(kind, 0..=2) {
            continue;
        }
        let Some(rest) = strs.get(name as usize..) else {
            continue;
        };
        let n = rest.iter().position(|b| *b == 0).unwrap_or(rest.len());
        if n > 0 {
            info.exports
                .push(String::from_utf8_lossy(&rest[..n]).into_owned());
        }
    }
    Some(info)
}

/// Whether `path` is a library this build can load: an ELF file, 64-bit,
/// for this processor. Read from the file only; nothing is loaded.
pub fn probe_library(path: &Path) -> Result<ElfInfo, String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let info = read_elf(&mut f)
        .ok_or("It is not a Linux library (it may be built for Windows or macOS).")?;
    if !info.wide || info.machine == EM_386 {
        return Err("It is a 32-bit plug-in; AudiForm 2 loads 64-bit plug-ins.".into());
    }
    if info.machine != host_machine() {
        return Err(format!(
            "It is built for another processor (machine {}).",
            info.machine
        ));
    }
    Ok(info)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A small little-endian ELF shared object: a null section, `.dynsym`
    /// with `names` (plus one undefined import), and `.dynstr`.
    pub(crate) fn fake_so(wide: bool, machine: u16, names: &[&str]) -> Vec<u8> {
        let (eh, sh, se) = if wide { (64, 64, 24) } else { (52, 40, 16) };
        let mut strs = vec![0u8];
        let mut offs = Vec::new();
        for n in names.iter().chain(&["imported"]) {
            offs.push(strs.len() as u32);
            strs.extend_from_slice(n.as_bytes());
            strs.push(0);
        }
        let mut syms = vec![0u8; se];
        for (i, &o) in offs.iter().enumerate() {
            let mut s = vec![0u8; se];
            s[0..4].copy_from_slice(&o.to_le_bytes());
            let defined = i < names.len();
            // Global function; the last one is an import (undefined).
            let (info, shndx) = (0x12u8, if defined { 1u16 } else { 0 });
            if wide {
                s[4] = info;
                s[6..8].copy_from_slice(&shndx.to_le_bytes());
            } else {
                s[12] = info;
                s[14..16].copy_from_slice(&shndx.to_le_bytes());
            }
            syms.extend(s);
        }
        let sym_off = eh;
        let str_off = sym_off + syms.len();
        let sh_off = (str_off + strs.len() + 7) & !7;
        let mut f = vec![0u8; sh_off + 3 * sh];
        f[0..4].copy_from_slice(b"\x7fELF");
        f[4] = if wide { 2 } else { 1 };
        f[5] = 1;
        f[6] = 1;
        f[16..18].copy_from_slice(&3u16.to_le_bytes());
        f[18..20].copy_from_slice(&machine.to_le_bytes());
        if wide {
            f[0x28..0x30].copy_from_slice(&(sh_off as u64).to_le_bytes());
            f[0x3A..0x3C].copy_from_slice(&(sh as u16).to_le_bytes());
            f[0x3C..0x3E].copy_from_slice(&3u16.to_le_bytes());
        } else {
            f[0x20..0x24].copy_from_slice(&(sh_off as u32).to_le_bytes());
            f[0x2E..0x30].copy_from_slice(&(sh as u16).to_le_bytes());
            f[0x30..0x32].copy_from_slice(&3u16.to_le_bytes());
        }
        f[sym_off..sym_off + syms.len()].copy_from_slice(&syms);
        f[str_off..str_off + strs.len()].copy_from_slice(&strs);
        let mut put = |k: usize, ty: u32, off: usize, size: usize, link: u32, ent: usize| {
            let h = sh_off + k * sh;
            f[h + 4..h + 8].copy_from_slice(&ty.to_le_bytes());
            if wide {
                f[h + 24..h + 32].copy_from_slice(&(off as u64).to_le_bytes());
                f[h + 32..h + 40].copy_from_slice(&(size as u64).to_le_bytes());
                f[h + 40..h + 44].copy_from_slice(&link.to_le_bytes());
                f[h + 56..h + 64].copy_from_slice(&(ent as u64).to_le_bytes());
            } else {
                f[h + 16..h + 20].copy_from_slice(&(off as u32).to_le_bytes());
                f[h + 20..h + 24].copy_from_slice(&(size as u32).to_le_bytes());
                f[h + 24..h + 28].copy_from_slice(&link.to_le_bytes());
                f[h + 36..h + 40].copy_from_slice(&(ent as u32).to_le_bytes());
            }
        };
        put(1, 11, sym_off, syms.len(), 2, se);
        put(2, 3, str_off, strs.len(), 0, 0);
        f
    }

    #[test]
    fn exports_are_read_without_loading() {
        for wide in [true, false] {
            let so = fake_so(wide, EM_X86_64, &["VSTPluginMain", "other"]);
            let info = read_elf(&mut std::io::Cursor::new(&so)).unwrap();
            assert_eq!(info.wide, wide);
            assert_eq!(info.machine, EM_X86_64);
            assert_eq!(
                info.exports,
                vec!["VSTPluginMain", "other"],
                "imports left out"
            );
        }
        assert!(read_elf(&mut std::io::Cursor::new(b"MZ not elf at all".to_vec())).is_none());
        assert!(read_elf(&mut std::io::Cursor::new(b"\x7fELF".to_vec())).is_none());
    }

    #[test]
    fn libraries_for_other_systems_are_told_apart() {
        let dir = std::env::temp_dir().join(format!("af2-elf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.so");
        std::fs::write(&p, fake_so(true, host_machine(), &["clap_entry"])).unwrap();
        assert!(is_elf(&p));
        assert_eq!(probe_library(&p).unwrap().exports, vec!["clap_entry"]);
        std::fs::write(&p, fake_so(false, EM_386, &["main"])).unwrap();
        assert!(probe_library(&p).unwrap_err().contains("32-bit"));
        let other = if host_machine() == EM_AARCH64 {
            EM_X86_64
        } else {
            EM_AARCH64
        };
        std::fs::write(&p, fake_so(true, other, &["main"])).unwrap();
        assert!(probe_library(&p).unwrap_err().contains("another processor"));
        std::fs::write(&p, b"MZ\x90\x00 a Windows DLL").unwrap();
        assert!(!is_elf(&p));
        assert!(probe_library(&p)
            .unwrap_err()
            .contains("not a Linux library"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_real_system_library_lists_its_functions() {
        // The C library is on every Linux system; where it lives varies.
        let found = [
            "/lib/x86_64-linux-gnu/libc.so.6",
            "/usr/lib/x86_64-linux-gnu/libc.so.6",
            "/usr/lib64/libc.so.6",
            "/usr/lib/libc.so.6",
            "/lib/aarch64-linux-gnu/libc.so.6",
        ]
        .iter()
        .map(Path::new)
        .find(|p| p.is_file());
        let Some(p) = found else {
            return;
        };
        let info = probe_library(p).unwrap();
        assert!(info.exports.iter().any(|e| e == "malloc"), "{p:?}");
    }
}
