// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The container AAF files use: a Compound File (structured storage), a
//! small file system of storages and streams inside one file, read from
//! Microsoft's public specification of the format ([MS-CFB]). Written
//! here from that document; no code from any AAF or CFB library.
//!
//! This is the first half of AAF import. The AAF object model on top of
//! it (property sets, strong and weak references, mobs, slots and
//! segments) is not read yet, so `.aaf` files do not open in the app.
//!
//! Layout, in short: a 512-byte header, then sectors of 512 or 4096
//! bytes. The FAT chains a stream's sectors; the sectors holding the FAT
//! are listed in the header (109 of them) and then in DIFAT sectors. A
//! directory of 128-byte entries names each storage and stream; the
//! entries under a storage form a binary tree hung from its `child`.
//! Streams shorter than the cutoff (4096 bytes) live in 64-byte mini
//! sectors inside the root entry's stream, chained by the mini FAT.
//!
//! [MS-CFB]: https://learn.microsoft.com/openspecs/windows_protocols/ms-cfb

const SIGNATURE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
const ENDOFCHAIN: u32 = 0xFFFF_FFFE;
const FREESECT: u32 = 0xFFFF_FFFF;
/// No sibling or child.
const NOSTREAM: u32 = 0xFFFF_FFFF;

/// What a directory entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Storage,
    Stream,
    Root,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
    /// The storage's class id (AAF stores each object's class here).
    pub clsid: [u8; 16],
    left: u32,
    right: u32,
    child: u32,
    start: u32,
    pub size: u64,
}

/// A compound file read into memory.
pub struct CompoundFile {
    data: Vec<u8>,
    sector: usize,
    mini_sector: usize,
    cutoff: u64,
    fat: Vec<u32>,
    minifat: Vec<u32>,
    /// The root entry's stream, holding the mini sectors.
    ministream: Vec<u8>,
    pub entries: Vec<Entry>,
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn bad(what: &str) -> String {
    format!("This file is not a readable compound file ({what}).")
}

/// Whether the bytes start like a compound file.
pub fn is_compound_file(bytes: &[u8]) -> bool {
    bytes.len() >= 512 && bytes[..8] == SIGNATURE
}

impl CompoundFile {
    pub fn open(path: &std::path::Path) -> Result<CompoundFile, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
        CompoundFile::parse(bytes)
    }

    pub fn parse(data: Vec<u8>) -> Result<CompoundFile, String> {
        if !is_compound_file(&data) {
            return Err(bad("no signature"));
        }
        if u16_at(&data, 28) != 0xFFFE {
            return Err(bad("byte order"));
        }
        let shift = u16_at(&data, 30);
        let mini_shift = u16_at(&data, 32);
        if !(shift == 9 || shift == 12) || mini_shift != 6 {
            return Err(bad("sector size"));
        }
        let mut cf = CompoundFile {
            data,
            sector: 1 << shift,
            mini_sector: 1 << mini_shift,
            cutoff: 0,
            fat: Vec::new(),
            minifat: Vec::new(),
            ministream: Vec::new(),
            entries: Vec::new(),
        };
        let h = &cf.data;
        let n_fat = u32_at(h, 44) as usize;
        let first_dir = u32_at(h, 48);
        cf.cutoff = u32_at(h, 56) as u64;
        let first_minifat = u32_at(h, 60);
        let mut difat_sector = u32_at(h, 68);
        let n_difat = u32_at(h, 72) as usize;
        // Where the FAT's sectors are: 109 in the header, the rest in a
        // chain of DIFAT sectors (each ending with the next one's number).
        let mut fat_sectors: Vec<u32> = (0..109).map(|i| u32_at(h, 76 + 4 * i)).collect();
        let per = cf.sector / 4;
        for _ in 0..n_difat {
            if difat_sector == ENDOFCHAIN || difat_sector == FREESECT {
                break;
            }
            let s = cf.sector_bytes(difat_sector).ok_or_else(|| bad("DIFAT"))?;
            fat_sectors.extend((0..per - 1).map(|i| u32_at(s, 4 * i)));
            difat_sector = u32_at(s, 4 * (per - 1));
        }
        fat_sectors.retain(|&s| s != FREESECT);
        if fat_sectors.len() < n_fat {
            return Err(bad("FAT"));
        }
        let mut fat = Vec::with_capacity(n_fat * per);
        for &s in fat_sectors.iter().take(n_fat) {
            let b = cf.sector_bytes(s).ok_or_else(|| bad("FAT"))?;
            fat.extend((0..per).map(|i| u32_at(b, 4 * i)));
        }
        cf.fat = fat;
        // The directory.
        let dir = cf.chain(first_dir, None)?;
        for e in dir.chunks_exact(128) {
            let len = (u16_at(e, 64) as usize).min(64);
            let units: Vec<u16> = (0..len / 2).map(|i| u16_at(e, 2 * i)).take_while(|&u| u != 0).collect();
            let kind = match e[66] {
                1 => Kind::Storage,
                2 => Kind::Stream,
                5 => Kind::Root,
                // Unused entries keep their places (ids count them).
                _ => Kind::Stream,
            };
            let unused = e[66] == 0;
            let mut clsid = [0; 16];
            clsid.copy_from_slice(&e[80..96]);
            let mut size = u64::from_le_bytes(e[120..128].try_into().unwrap());
            if shift == 9 {
                // Version 3 files: only the low half is meant.
                size &= 0xFFFF_FFFF;
            }
            cf.entries.push(Entry {
                name: if unused { String::new() } else { String::from_utf16_lossy(&units) },
                kind,
                clsid,
                left: u32_at(e, 68),
                right: u32_at(e, 72),
                child: u32_at(e, 76),
                start: u32_at(e, 116),
                size: if unused { 0 } else { size },
            });
        }
        if cf.entries.first().map(|e| e.kind) != Some(Kind::Root) {
            return Err(bad("no root entry"));
        }
        // The mini stream and its FAT.
        let root = cf.entries[0].clone();
        if root.size > 0 {
            cf.ministream = cf.chain(root.start, Some(root.size))?;
        }
        if first_minifat != ENDOFCHAIN && first_minifat != FREESECT {
            let b = cf.chain(first_minifat, None)?;
            cf.minifat = b.chunks_exact(4).map(|c| u32_at(c, 0)).collect();
        }
        Ok(cf)
    }

    fn sector_bytes(&self, n: u32) -> Option<&[u8]> {
        let at = (n as usize).checked_add(1)?.checked_mul(self.sector)?;
        self.data.get(at..at.checked_add(self.sector)?)
    }

    /// A chain of sectors through the FAT, cut to `size` when given.
    fn chain(&self, first: u32, size: Option<u64>) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        let mut s = first;
        let mut steps = 0;
        while s != ENDOFCHAIN {
            steps += 1;
            if steps > self.fat.len() + 1 {
                return Err(bad("a sector chain loops"));
            }
            let b = self.sector_bytes(s).ok_or_else(|| bad("a sector past the end"))?;
            out.extend_from_slice(b);
            if size.is_some_and(|n| out.len() as u64 >= n) {
                break;
            }
            s = *self.fat.get(s as usize).ok_or_else(|| bad("a broken chain"))?;
        }
        if let Some(n) = size {
            if (out.len() as u64) < n {
                return Err(bad("a stream is cut short"));
            }
            out.truncate(n as usize);
        }
        Ok(out)
    }

    fn mini_chain(&self, first: u32, size: u64) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(size as usize);
        let mut s = first;
        let mut steps = 0;
        while (out.len() as u64) < size {
            steps += 1;
            if s == ENDOFCHAIN || steps > self.minifat.len() + 1 {
                return Err(bad("a mini stream is cut short"));
            }
            let at = s as usize * self.mini_sector;
            let b = self
                .ministream
                .get(at..at + self.mini_sector)
                .ok_or_else(|| bad("a mini sector past the end"))?;
            out.extend_from_slice(b);
            s = *self.minifat.get(s as usize).ok_or_else(|| bad("a broken mini chain"))?;
        }
        out.truncate(size as usize);
        Ok(out)
    }

    /// The entries directly inside a storage (ids into `entries`), in
    /// the directory's order.
    pub fn children(&self, id: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let Some(e) = self.entries.get(id) else {
            return out;
        };
        // In-order walk of the sibling tree, guarded against loops.
        let mut stack = Vec::new();
        let mut seen = vec![false; self.entries.len()];
        let mut at = e.child;
        loop {
            while at != NOSTREAM && (at as usize) < self.entries.len() && !seen[at as usize] {
                seen[at as usize] = true;
                stack.push(at as usize);
                at = self.entries[at as usize].left;
            }
            let Some(n) = stack.pop() else {
                break;
            };
            out.push(n);
            at = self.entries[n].right;
        }
        out
    }

    /// An entry by its path from the root, names separated by `/`
    /// (compared without case, as the format does).
    pub fn find(&self, path: &str) -> Option<usize> {
        let mut id = 0;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            id = self
                .children(id)
                .into_iter()
                .find(|&c| self.entries[c].name.to_uppercase() == part.to_uppercase())?;
        }
        Some(id)
    }

    /// A stream's bytes.
    pub fn read(&self, id: usize) -> Result<Vec<u8>, String> {
        let e = self.entries.get(id).ok_or_else(|| bad("no such entry"))?;
        if e.kind != Kind::Stream {
            return Err(format!("{} is not a stream.", e.name));
        }
        if e.size == 0 {
            return Ok(Vec::new());
        }
        if e.size < self.cutoff {
            self.mini_chain(e.start, e.size)
        } else {
            self.chain(e.start, Some(e.size))
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// One storage or stream for [`write`].
    pub enum Node {
        Storage(&'static str, [u8; 16], Vec<Node>),
        Stream(&'static str, Vec<u8>),
    }

    /// A minimal version 3 compound file (512-byte sectors): enough to
    /// test the reader with streams on both sides of the mini cutoff.
    /// Siblings are written as a chain of right links, a valid (if
    /// unbalanced) tree.
    pub fn write(root: Vec<Node>) -> Vec<u8> {
        const SEC: usize = 512;
        struct Flat {
            name: String,
            kind: u8,
            clsid: [u8; 16],
            child: u32,
            right: u32,
            data: Vec<u8>,
            start: u32,
        }
        fn flatten(nodes: Vec<Node>, out: &mut Vec<Flat>) -> u32 {
            let mut first = NOSTREAM;
            let mut prev: Option<usize> = None;
            for n in nodes {
                let id = out.len();
                let (name, kind, clsid, kids, data) = match n {
                    Node::Storage(name, c, kids) => (name, 1, c, kids, Vec::new()),
                    Node::Stream(name, d) => (name, 2, [0; 16], Vec::new(), d),
                };
                out.push(Flat { name: name.into(), kind, clsid, child: NOSTREAM, right: NOSTREAM, data, start: ENDOFCHAIN });
                let child = flatten(kids, out);
                out[id].child = child;
                match prev {
                    Some(p) => out[p].right = id as u32,
                    None => first = id as u32,
                }
                prev = Some(id);
            }
            first
        }
        let mut flat = vec![Flat { name: "Root Entry".into(), kind: 5, clsid: [0; 16], child: NOSTREAM, right: NOSTREAM, data: Vec::new(), start: ENDOFCHAIN }];
        let child = flatten(root, &mut flat);
        flat[0].child = child;
        // Small streams into the mini stream, the rest into sectors.
        let mut mini = Vec::new();
        let mut minifat: Vec<u32> = Vec::new();
        for f in flat.iter_mut().filter(|f| f.kind == 2 && !f.data.is_empty() && f.data.len() < 4096) {
            let first = minifat.len() as u32;
            let n = f.data.len().div_ceil(64);
            for i in 0..n {
                minifat.push(if i + 1 == n { ENDOFCHAIN } else { first + i as u32 + 1 });
            }
            f.start = first;
            mini.extend_from_slice(&f.data);
            mini.resize(minifat.len() * 64, 0);
        }
        let secs = |n: usize| n.div_ceil(SEC);
        let n_dir = secs(flat.len() * 128);
        let n_minifat = secs(minifat.len() * 4);
        let n_mini = secs(mini.len());
        let big: usize = flat.iter().filter(|f| f.kind == 2 && f.data.len() >= 4096).map(|f| secs(f.data.len())).sum();
        // One FAT sector holds 128 entries; enough for these tests.
        let body = n_dir + n_minifat + n_mini + big;
        let n_fat = (body + 1).div_ceil(127).max(1);
        assert!(n_fat <= 109);
        let total = n_fat + body;
        let mut fat = vec![FREESECT; n_fat * 128];
        for f in fat.iter_mut().take(n_fat) {
            *f = 0xFFFF_FFFD;
        }
        let mut next = n_fat as u32;
        let mut run = |fat: &mut Vec<u32>, n: usize| -> u32 {
            if n == 0 {
                return ENDOFCHAIN;
            }
            let first = next;
            for i in 0..n as u32 {
                fat[(first + i) as usize] = if i + 1 == n as u32 { ENDOFCHAIN } else { first + i + 1 };
            }
            next += n as u32;
            first
        };
        let dir_start = run(&mut fat, n_dir);
        let minifat_start = run(&mut fat, n_minifat);
        flat[0].start = run(&mut fat, n_mini);
        for f in flat.iter_mut().filter(|f| f.kind == 2 && f.data.len() >= 4096) {
            f.start = run(&mut fat, secs(f.data.len()));
        }
        let mut out = vec![0u8; SEC * (total + 1)];
        out[..8].copy_from_slice(&SIGNATURE);
        let put16 = |o: &mut Vec<u8>, at: usize, v: u16| o[at..at + 2].copy_from_slice(&v.to_le_bytes());
        let put32 = |o: &mut Vec<u8>, at: usize, v: u32| o[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put16(&mut out, 24, 0x3E);
        put16(&mut out, 26, 3);
        put16(&mut out, 28, 0xFFFE);
        put16(&mut out, 30, 9);
        put16(&mut out, 32, 6);
        put32(&mut out, 44, n_fat as u32);
        put32(&mut out, 48, dir_start);
        put32(&mut out, 56, 4096);
        put32(&mut out, 60, if n_minifat > 0 { minifat_start } else { ENDOFCHAIN });
        put32(&mut out, 64, n_minifat as u32);
        put32(&mut out, 68, ENDOFCHAIN);
        for i in 0..109 {
            put32(&mut out, 76 + 4 * i, if i < n_fat { i as u32 } else { FREESECT });
        }
        let at = |s: u32| (s as usize + 1) * SEC;
        for (i, v) in fat.iter().enumerate() {
            put32(&mut out, SEC + 4 * i, *v);
        }
        let d0 = at(dir_start);
        // Unused directory slots: empty entries with no links.
        for slot in flat.len()..n_dir * 4 {
            let e = d0 + slot * 128;
            for k in [68, 72, 76] {
                put32(&mut out, e + k, NOSTREAM);
            }
        }
        for (i, f) in flat.iter().enumerate() {
            let e = d0 + i * 128;
            let units: Vec<u16> = f.name.encode_utf16().collect();
            for (k, u) in units.iter().enumerate() {
                put16(&mut out, e + 2 * k, *u);
            }
            put16(&mut out, e + 64, (units.len() as u16 + 1) * 2);
            out[e + 66] = f.kind;
            out[e + 67] = 1;
            put32(&mut out, e + 68, NOSTREAM);
            put32(&mut out, e + 72, f.right);
            put32(&mut out, e + 76, f.child);
            out[e + 80..e + 96].copy_from_slice(&f.clsid);
            let (start, size) = if f.kind == 5 { (f.start, mini.len()) } else { (f.start, f.data.len()) };
            put32(&mut out, e + 116, if size == 0 { ENDOFCHAIN } else { start });
            put32(&mut out, e + 120, size as u32);
        }
        for (i, v) in minifat.iter().enumerate() {
            put32(&mut out, at(minifat_start) + 4 * i, *v);
        }
        if n_mini > 0 {
            let m = at(flat[0].start);
            out[m..m + mini.len()].copy_from_slice(&mini);
        }
        for f in flat.iter().filter(|f| f.kind == 2 && f.data.len() >= 4096) {
            let s = at(f.start);
            out[s..s + f.data.len()].copy_from_slice(&f.data);
        }
        out
    }

    fn sample() -> Vec<u8> {
        let big: Vec<u8> = (0..10_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let clsid = [7; 16];
        write(vec![
            Node::Storage(
                "Header-2",
                clsid,
                vec![
                    Node::Stream("properties", b"small one".to_vec()),
                    Node::Storage("Content-3b03", [1; 16], vec![Node::Stream("properties", vec![9; 100])]),
                    Node::Stream("essence", big),
                ],
            ),
            Node::Stream("MetaDictionary", vec![]),
        ])
    }

    #[test]
    fn reads_storages_and_streams_on_both_sides_of_the_cutoff() {
        let cf = CompoundFile::parse(sample()).unwrap();
        let names: Vec<&str> = cf.children(0).iter().map(|&c| cf.entries[c].name.as_str()).collect();
        assert_eq!(names, ["Header-2", "MetaDictionary"]);
        let h = cf.find("Header-2").unwrap();
        assert_eq!(cf.entries[h].kind, Kind::Storage);
        assert_eq!(cf.entries[h].clsid, [7; 16]);
        assert_eq!(cf.read(cf.find("/header-2/PROPERTIES").unwrap()).unwrap(), b"small one");
        assert_eq!(cf.read(cf.find("Header-2/Content-3b03/properties").unwrap()).unwrap(), vec![9; 100]);
        let big = cf.read(cf.find("Header-2/essence").unwrap()).unwrap();
        assert_eq!(big.len(), 10_000);
        assert!(big.iter().enumerate().all(|(i, &b)| b == (i as u32 * 7 % 251) as u8));
        assert!(cf.read(cf.find("MetaDictionary").unwrap()).unwrap().is_empty());
        assert!(cf.find("Header-2/nothing").is_none());
        assert!(cf.read(h).is_err(), "a storage is not a stream");
    }

    #[test]
    fn broken_files_are_refused_not_followed() {
        assert!(CompoundFile::parse(b"not a compound file".to_vec()).is_err());
        let mut b = sample();
        // A FAT that points a chain back at itself.
        let dir_start = u32_at(&b, 48) as usize;
        b[512 + 4 * dir_start..512 + 4 * dir_start + 4].copy_from_slice(&(dir_start as u32).to_le_bytes());
        assert!(CompoundFile::parse(b).is_err());
        // Cut short.
        let b = sample();
        assert!(CompoundFile::parse(b[..1024].to_vec()).is_err());
    }
}
