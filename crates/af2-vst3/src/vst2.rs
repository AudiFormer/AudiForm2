// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! VST 2 plug-ins: the binary interface and the parts of hosting them that
//! need no plug-in loaded (ids, reading a DLL's exports, MIDI packing).
//!
//! Written from public descriptions of the VST 2.4 binary interface (the
//! `AEffect` layout, opcode numbers and event records); no part of
//! Steinberg's VST 2 SDK is used or needed. Only what AudiForm 2 calls is
//! named here. Every value matches one of two open-source clean-room
//! headers, VeSTige (LMMS) and FST (IEM), kept unmodified in
//! `vst2-reference/` and checked by `tests/vst2_reference.rs`.
//!
//! VST 2 plug-ins are handed to the rest of the crate as if they were VST3
//! classes: a class id of `56535432` ("VST2"), the plug-in's 4-character
//! id and a hash of its name, and the DLL as the "bundle". The host process
//! tells the two apart by the bundle's extension ([`LIB_EXT`]: `.dll` on
//! Windows, `.so` on Linux).

use std::ffi::c_void;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::protocol::{NoteEvent, Timed};

/// `'VstP'`, the first field of every `AEffect`.
pub const MAGIC: i32 = i32::from_be_bytes(*b"VstP");

/// The class id prefix of a VST 2 plug-in ("VST2" in hex).
pub const CID_PREFIX: &str = "56535432";

pub type Dispatcher =
    unsafe extern "C" fn(*mut AEffect, i32, i32, isize, *mut c_void, f32) -> isize;
pub type ProcessFn = unsafe extern "C" fn(*mut AEffect, *const *const f32, *const *mut f32, i32);
pub type ProcessDoubleFn =
    unsafe extern "C" fn(*mut AEffect, *const *const f64, *const *mut f64, i32);
pub type SetParameterFn = unsafe extern "C" fn(*mut AEffect, i32, f32);
pub type GetParameterFn = unsafe extern "C" fn(*mut AEffect, i32) -> f32;
/// The host's callback (`audioMaster`): same shape as the dispatcher.
pub type HostCallback =
    unsafe extern "C" fn(*mut AEffect, i32, i32, isize, *mut c_void, f32) -> isize;
/// `VSTPluginMain` / `main`.
pub type MainFn = unsafe extern "C" fn(HostCallback) -> *mut AEffect;

/// The plug-in object every VST 2 plug-in hands out.
#[repr(C)]
pub struct AEffect {
    pub magic: i32,
    pub dispatcher: Option<Dispatcher>,
    /// The old accumulating process call.
    pub process: Option<ProcessFn>,
    pub set_parameter: Option<SetParameterFn>,
    pub get_parameter: Option<GetParameterFn>,
    pub num_programs: i32,
    pub num_params: i32,
    pub num_inputs: i32,
    pub num_outputs: i32,
    pub flags: i32,
    /// Reserved for the host: AudiForm keeps its per-plug-in context here.
    pub resvd1: isize,
    pub resvd2: isize,
    pub initial_delay: i32,
    pub real_qualities: i32,
    pub off_qualities: i32,
    pub io_ratio: f32,
    pub object: *mut c_void,
    pub user: *mut c_void,
    pub unique_id: i32,
    pub version: i32,
    pub process_replacing: Option<ProcessFn>,
    pub process_double_replacing: Option<ProcessDoubleFn>,
    pub future: [u8; 56],
}

/// `AEffect.flags`.
pub mod flags {
    pub const HAS_EDITOR: i32 = 1;
    pub const CAN_REPLACING: i32 = 1 << 4;
    pub const PROGRAM_CHUNKS: i32 = 1 << 5;
    pub const IS_SYNTH: i32 = 1 << 8;
    pub const CAN_DOUBLE_REPLACING: i32 = 1 << 12;
}

/// Dispatcher opcodes (host to plug-in).
pub mod eff {
    pub const OPEN: i32 = 0;
    pub const CLOSE: i32 = 1;
    pub const SET_PROGRAM: i32 = 2;
    pub const GET_PROGRAM: i32 = 3;
    pub const GET_PARAM_LABEL: i32 = 6;
    pub const GET_PARAM_NAME: i32 = 8;
    pub const SET_SAMPLE_RATE: i32 = 10;
    pub const SET_BLOCK_SIZE: i32 = 11;
    pub const MAINS_CHANGED: i32 = 12;
    pub const EDIT_GET_RECT: i32 = 13;
    pub const EDIT_OPEN: i32 = 14;
    pub const EDIT_CLOSE: i32 = 15;
    pub const EDIT_IDLE: i32 = 19;
    pub const GET_CHUNK: i32 = 23;
    pub const SET_CHUNK: i32 = 24;
    pub const PROCESS_EVENTS: i32 = 25;
    pub const GET_PLUG_CATEGORY: i32 = 35;
    pub const GET_EFFECT_NAME: i32 = 45;
    pub const GET_VENDOR_STRING: i32 = 47;
    pub const GET_PRODUCT_STRING: i32 = 48;
    pub const GET_VENDOR_VERSION: i32 = 49;
    pub const CAN_DO: i32 = 51;
    pub const GET_TAIL_SIZE: i32 = 52;
    pub const START_PROCESS: i32 = 71;
    pub const STOP_PROCESS: i32 = 72;
}

/// Host callback opcodes (plug-in to host).
pub mod am {
    pub const AUTOMATE: i32 = 0;
    pub const VERSION: i32 = 1;
    pub const CURRENT_ID: i32 = 2;
    pub const IDLE: i32 = 3;
    pub const WANT_MIDI: i32 = 6;
    pub const GET_TIME: i32 = 7;
    pub const PROCESS_EVENTS: i32 = 8;
    pub const IO_CHANGED: i32 = 13;
    pub const NEED_IDLE: i32 = 14;
    pub const SIZE_WINDOW: i32 = 15;
    pub const GET_SAMPLE_RATE: i32 = 16;
    pub const GET_BLOCK_SIZE: i32 = 17;
    pub const GET_INPUT_LATENCY: i32 = 18;
    pub const GET_OUTPUT_LATENCY: i32 = 19;
    pub const WILL_REPLACE_OR_ACCUMULATE: i32 = 22;
    pub const GET_CURRENT_PROCESS_LEVEL: i32 = 23;
    pub const GET_AUTOMATION_STATE: i32 = 24;
    pub const GET_VENDOR_STRING: i32 = 32;
    pub const GET_PRODUCT_STRING: i32 = 33;
    pub const GET_VENDOR_VERSION: i32 = 34;
    pub const CAN_DO: i32 = 37;
    pub const GET_LANGUAGE: i32 = 38;
    pub const GET_DIRECTORY: i32 = 41;
    pub const UPDATE_DISPLAY: i32 = 42;
    pub const BEGIN_EDIT: i32 = 43;
    pub const END_EDIT: i32 = 44;
}

/// The VST version this host speaks (2.4).
pub const HOST_VERSION: isize = 2400;

/// `VstEvent.type` of a MIDI event.
pub const MIDI_TYPE: i32 = 1;

/// One MIDI message for `effProcessEvents` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VstMidiEvent {
    pub kind: i32,
    pub byte_size: i32,
    pub delta_frames: i32,
    pub flags: i32,
    pub note_length: i32,
    pub note_offset: i32,
    pub midi_data: [u8; 4],
    pub detune: i8,
    pub note_off_velocity: u8,
    pub reserved1: u8,
    pub reserved2: u8,
}

/// The head of `VstEvents`: a count, a reserved word, then that many
/// event pointers (declared as two; really as many as the count says).
#[repr(C)]
pub struct VstEventsHead {
    pub num_events: i32,
    pub reserved: isize,
}

/// The transport, as `audioMasterGetTime` hands it out.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct VstTimeInfo {
    pub sample_pos: f64,
    pub sample_rate: f64,
    pub nano_seconds: f64,
    pub ppq_pos: f64,
    pub tempo: f64,
    pub bar_start_pos: f64,
    pub cycle_start_pos: f64,
    pub cycle_end_pos: f64,
    pub time_sig_numerator: i32,
    pub time_sig_denominator: i32,
    pub smpte_offset: i32,
    pub smpte_frame_rate: i32,
    pub samples_to_next_clock: i32,
    pub flags: i32,
}

/// `VstTimeInfo.flags`.
pub mod time {
    pub const TRANSPORT_PLAYING: i32 = 1 << 1;
    pub const PPQ_POS_VALID: i32 = 1 << 9;
    pub const TEMPO_VALID: i32 = 1 << 10;
    pub const BARS_VALID: i32 = 1 << 11;
    pub const TIME_SIG_VALID: i32 = 1 << 13;
}

/// An editor's size, as `effEditGetRect` points at it.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ERect {
    pub top: i16,
    pub left: i16,
    pub bottom: i16,
    pub right: i16,
}

/// `effGetPlugCategory` answers.
pub mod category {
    pub const EFFECT: isize = 1;
    pub const SYNTH: isize = 2;
    pub const ANALYSIS: isize = 3;
    pub const MASTERING: isize = 4;
    pub const SPACIALIZER: isize = 5;
    pub const ROOM_FX: isize = 6;
    pub const SURROUND_FX: isize = 7;
    pub const RESTORATION: isize = 8;
    pub const SHELL: isize = 10;
    pub const GENERATOR: isize = 11;
}

// ---- Events --------------------------------------------------------------

/// Most MIDI events handed over in one block; more are dropped.
pub const MAX_EVENTS: usize = 1024;

/// The MIDI bytes of one note or controller event, and its detune
/// (cents, -64..63).
pub fn midi_bytes(e: &NoteEvent) -> ([u8; 3], i8) {
    let v7 = |v: f32| (v.clamp(0.0, 1.0) * 127.0).round() as u8;
    match *e {
        NoteEvent::On {
            pitch,
            velocity,
            channel,
            tuning,
        } => (
            [
                0x90 | (channel & 15),
                pitch & 0x7f,
                // Velocity 0 would read as a note off.
                v7(velocity).max(1),
            ],
            tuning.round().clamp(-64.0, 63.0) as i8,
        ),
        NoteEvent::Off { pitch, channel } => ([0x80 | (channel & 15), pitch & 0x7f, 0], 0),
        NoteEvent::Control {
            controller,
            value,
            channel,
        } => {
            let ch = channel & 15;
            match controller {
                0..=127 => ([0xB0 | ch, controller, v7(value)], 0),
                128 => ([0xD0 | ch, v7(value), 0], 0),
                _ => {
                    let bend = (value.clamp(0.0, 1.0) * 16383.0).round() as u16;
                    ([0xE0 | ch, (bend & 0x7f) as u8, (bend >> 7) as u8], 0)
                }
            }
        }
    }
}

/// A block's events in the form `effProcessEvents` takes. Boxed so the
/// pointers in it stay put.
#[repr(C)]
pub struct EventBlock {
    pub head: VstEventsHead,
    pub ptrs: [*mut VstMidiEvent; MAX_EVENTS],
    pub midi: [VstMidiEvent; MAX_EVENTS],
}

unsafe impl Send for EventBlock {}

impl EventBlock {
    pub fn new() -> Box<EventBlock> {
        let mut b = Box::new(EventBlock {
            head: VstEventsHead {
                num_events: 0,
                reserved: 0,
            },
            ptrs: [std::ptr::null_mut(); MAX_EVENTS],
            midi: [VstMidiEvent::default(); MAX_EVENTS],
        });
        for i in 0..MAX_EVENTS {
            b.ptrs[i] = &mut b.midi[i];
        }
        b
    }

    pub fn len(&self) -> usize {
        self.head.num_events as usize
    }

    pub fn is_empty(&self) -> bool {
        self.head.num_events == 0
    }

    /// Fills the block with the events at frames `at..at + n`, timed from
    /// `at`, in order.
    pub fn fill(&mut self, events: &[Timed], at: usize, n: usize) {
        let mut k = 0;
        for e in events {
            let off = e.offset as usize;
            if off < at || off >= at + n {
                continue;
            }
            if k == MAX_EVENTS {
                break;
            }
            let (bytes, detune) = midi_bytes(&e.event);
            self.midi[k] = VstMidiEvent {
                kind: MIDI_TYPE,
                byte_size: std::mem::size_of::<VstMidiEvent>() as i32,
                delta_frames: (off - at) as i32,
                flags: 0,
                note_length: 0,
                note_offset: 0,
                midi_data: [bytes[0], bytes[1], bytes[2], 0],
                detune,
                note_off_velocity: 0,
                reserved1: 0,
                reserved2: 0,
            };
            k += 1;
        }
        self.head.num_events = k as i32;
    }

    /// The pointer `effProcessEvents` takes.
    pub fn as_ptr(&mut self) -> *mut c_void {
        (self as *mut EventBlock).cast()
    }
}

// ---- Ids -----------------------------------------------------------------

use crate::clap::fnv1a64;

/// The class id AudiForm gives a VST 2 plug-in: the prefix, its own id,
/// and a hash of its name (some makers gave every plug-in id 0).
pub fn cid_for(unique_id: i32, name: &str) -> String {
    format!(
        "{CID_PREFIX}{:08X}{:016X}",
        unique_id as u32,
        fnv1a64(&name.trim().to_lowercase())
    )
}

pub fn is_vst2_cid(cid: &str) -> bool {
    cid.len() == 32 && cid[..8].eq_ignore_ascii_case(CID_PREFIX)
}

/// The file name ending of a VST 2 plug-in on this system.
pub const LIB_EXT: &str = if cfg!(windows) { "dll" } else { "so" };

/// A VST 2 plug-in's "bundle" is its library (a DLL on Windows, a `.so`
/// on Linux).
pub fn is_vst2_path(p: &Path) -> bool {
    p.extension()
        .is_some_and(|x| x.eq_ignore_ascii_case(LIB_EXT))
}

/// The 4-character id written as text when it is printable (`ADr2`), as
/// hex otherwise.
pub fn id_text(unique_id: i32) -> String {
    let b = unique_id.to_be_bytes();
    if b.iter().all(|c| c.is_ascii_graphic()) {
        String::from_utf8_lossy(&b).into_owned()
    } else {
        format!("{:08X}", unique_id as u32)
    }
}

/// The menu sub-categories (VST3 style) of a VST 2 plug-in.
pub fn sub_categories(category: isize, synth: bool, name: &str) -> String {
    let drum = name.to_lowercase().contains("drum");
    if synth || category == category::SYNTH {
        return if drum {
            "Instrument|Drum".into()
        } else {
            "Instrument|Synth".into()
        };
    }
    let kind = match category {
        category::ANALYSIS => "Analyzer",
        category::MASTERING => "Mastering",
        category::SPACIALIZER | category::SURROUND_FX => "Spatial",
        category::ROOM_FX => "Reverb",
        category::RESTORATION => "Restoration",
        category::GENERATOR => "Generator",
        _ => "",
    };
    if kind.is_empty() {
        "Fx".into()
    } else {
        format!("Fx|{kind}")
    }
}

/// Reads a C string out of a buffer a plug-in wrote into.
pub fn c_text(buf: &[u8]) -> String {
    let n = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    // Plug-ins write in their own code page; anything not UTF-8 is read
    // as Latin-1, which keeps names like "Écho" readable.
    match std::str::from_utf8(&buf[..n]) {
        Ok(s) => s.trim().to_string(),
        Err(_) => buf[..n]
            .iter()
            .map(|&b| b as char)
            .collect::<String>()
            .trim()
            .to_string(),
    }
}

// ---- DLL exports -----------------------------------------------------------

/// What a DLL's headers say, read from the file without loading it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PeInfo {
    /// `IMAGE_FILE_HEADER.Machine`: 0x8664 x64, 0xAA64 ARM64, 0x14C x86.
    pub machine: u16,
    pub exports: Vec<String>,
}

pub const MACHINE_X64: u16 = 0x8664;
pub const MACHINE_ARM64: u16 = 0xAA64;
pub const MACHINE_X86: u16 = 0x14C;

/// The machine this build runs on.
pub fn host_machine() -> u16 {
    if cfg!(target_arch = "aarch64") {
        MACHINE_ARM64
    } else if cfg!(target_arch = "x86") {
        MACHINE_X86
    } else {
        MACHINE_X64
    }
}

fn rd<R: Read + Seek>(f: &mut R, at: u64, n: usize) -> Option<Vec<u8>> {
    f.seek(SeekFrom::Start(at)).ok()?;
    let mut b = vec![0u8; n];
    f.read_exact(&mut b).ok()?;
    Some(b)
}

fn u16_le(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_le(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Reads a PE file's machine and exported names.
pub fn read_pe<R: Read + Seek>(f: &mut R) -> Option<PeInfo> {
    let dos = rd(f, 0, 64)?;
    if &dos[..2] != b"MZ" {
        return None;
    }
    let pe = u32_le(&dos, 0x3C)? as u64;
    let head = rd(f, pe, 24)?;
    if &head[..4] != b"PE\0\0" {
        return None;
    }
    let machine = u16_le(&head, 4)?;
    let n_sections = u16_le(&head, 6)? as usize;
    let opt_size = u16_le(&head, 20)? as usize;
    let opt = rd(f, pe + 24, opt_size)?;
    let magic = u16_le(&opt, 0)?;
    // The data directories start at 96 (PE32) or 112 (PE32+); the export
    // table is the first.
    let dirs = match magic {
        0x10b => 96,
        0x20b => 112,
        _ => return None,
    };
    let mut info = PeInfo {
        machine,
        exports: Vec::new(),
    };
    let (Some(exp_rva), Some(_exp_size)) = (u32_le(&opt, dirs), u32_le(&opt, dirs + 4)) else {
        return Some(info);
    };
    if exp_rva == 0 {
        return Some(info);
    }
    let sec = rd(f, pe + 24 + opt_size as u64, n_sections * 40)?;
    let to_file = |rva: u32| -> Option<u64> {
        for s in sec.as_chunks::<40>().0 {
            let vsize = u32_le(s, 8)?;
            let va = u32_le(s, 12)?;
            let raw_size = u32_le(s, 16)?;
            let raw = u32_le(s, 20)?;
            if rva >= va && rva < va + vsize.max(raw_size) {
                return Some(u64::from(rva - va) + u64::from(raw));
            }
        }
        None
    };
    let dir = rd(f, to_file(exp_rva)?, 40)?;
    let n_names = (u32_le(&dir, 24)? as usize).min(65_536);
    let names_rva = u32_le(&dir, 32)?;
    if n_names == 0 {
        return Some(info);
    }
    let names = rd(f, to_file(names_rva)?, n_names * 4)?;
    for i in 0..n_names {
        let Some(at) = u32_le(&names, i * 4).and_then(to_file) else {
            continue;
        };
        let Some(raw) = rd(f, at, 64).or_else(|| rd(f, at, 16)) else {
            continue;
        };
        let n = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
        info.exports
            .push(String::from_utf8_lossy(&raw[..n]).into_owned());
    }
    Some(info)
}

/// Whether `path` is a VST 2 plug-in this build can load: a library for
/// this system and machine exporting `VSTPluginMain` (or the older
/// `main`). Read from the file only; nothing is loaded.
pub fn probe_dll(path: &Path) -> Result<(), String> {
    if cfg!(windows) {
        probe_pe(path)
    } else {
        probe_so(path)
    }
}

/// [`probe_dll`] for a Windows DLL.
pub fn probe_pe(path: &Path) -> Result<(), String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let info = read_pe(&mut f).ok_or("It is not a Windows DLL.")?;
    let entry = info
        .exports
        .iter()
        .any(|e| e == "VSTPluginMain" || e == "main" || e == "MAIN");
    if !entry {
        return Err("It is not a VST 2 plug-in.".into());
    }
    if info.machine != host_machine() {
        return Err(match info.machine {
            MACHINE_X86 => "It is a 32-bit plug-in; AudiForm 2 loads 64-bit plug-ins.".into(),
            m => format!("It is built for another processor (machine {m:04X})."),
        });
    }
    Ok(())
}

/// [`probe_dll`] for a Linux `.so`.
pub fn probe_so(path: &Path) -> Result<(), String> {
    let info = crate::elf::probe_library(path)?;
    let entry = info
        .exports
        .iter()
        .any(|e| e == "VSTPluginMain" || e == "main");
    if entry {
        Ok(())
    } else {
        Err("It is not a VST 2 plug-in.".into())
    }
}

pub fn is_vst2_dll(path: &Path) -> bool {
    is_vst2_path(path) && probe_dll(path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn aeffect_layout_matches_the_abi() {
        assert_eq!(MAGIC, 0x5673_7450);
        if size_of::<usize>() == 8 {
            assert_eq!(offset_of!(AEffect, magic), 0);
            assert_eq!(offset_of!(AEffect, dispatcher), 8);
            assert_eq!(offset_of!(AEffect, process), 16);
            assert_eq!(offset_of!(AEffect, set_parameter), 24);
            assert_eq!(offset_of!(AEffect, get_parameter), 32);
            assert_eq!(offset_of!(AEffect, num_programs), 40);
            assert_eq!(offset_of!(AEffect, num_params), 44);
            assert_eq!(offset_of!(AEffect, num_inputs), 48);
            assert_eq!(offset_of!(AEffect, num_outputs), 52);
            assert_eq!(offset_of!(AEffect, flags), 56);
            assert_eq!(offset_of!(AEffect, resvd1), 64);
            assert_eq!(offset_of!(AEffect, resvd2), 72);
            assert_eq!(offset_of!(AEffect, initial_delay), 80);
            assert_eq!(offset_of!(AEffect, io_ratio), 92);
            assert_eq!(offset_of!(AEffect, object), 96);
            assert_eq!(offset_of!(AEffect, user), 104);
            assert_eq!(offset_of!(AEffect, unique_id), 112);
            assert_eq!(offset_of!(AEffect, version), 116);
            assert_eq!(offset_of!(AEffect, process_replacing), 120);
            assert_eq!(offset_of!(AEffect, process_double_replacing), 128);
            assert_eq!(offset_of!(AEffect, future), 136);
            assert_eq!(size_of::<AEffect>(), 192);
            assert_eq!(offset_of!(EventBlock, ptrs), 16);
        }
        assert_eq!(size_of::<VstMidiEvent>(), 32);
        assert_eq!(offset_of!(VstMidiEvent, midi_data), 24);
        assert_eq!(offset_of!(VstMidiEvent, detune), 28);
        assert_eq!(size_of::<VstTimeInfo>(), 88);
        assert_eq!(offset_of!(VstTimeInfo, time_sig_numerator), 64);
        assert_eq!(offset_of!(VstTimeInfo, flags), 84);
        assert_eq!(size_of::<ERect>(), 8);
    }

    #[test]
    fn events_pack_as_midi_bytes() {
        let on = NoteEvent::On {
            pitch: 36,
            velocity: 1.0,
            channel: 9,
            tuning: -12.4,
        };
        assert_eq!(midi_bytes(&on), ([0x99, 36, 127], -12));
        let soft = NoteEvent::On {
            pitch: 200,
            velocity: 0.0,
            channel: 0,
            tuning: 0.0,
        };
        assert_eq!(
            midi_bytes(&soft).0,
            [0x90, 200 & 0x7f, 1],
            "never velocity 0"
        );
        let off = NoteEvent::Off {
            pitch: 38,
            channel: 2,
        };
        assert_eq!(midi_bytes(&off).0, [0x82, 38, 0]);
        let cc = |controller, value| NoteEvent::Control {
            controller,
            value,
            channel: 0,
        };
        assert_eq!(midi_bytes(&cc(64, 1.0)).0, [0xB0, 64, 127]);
        assert_eq!(midi_bytes(&cc(128, 0.5)).0, [0xD0, 64, 0]);
        // Pitch bend: the middle is 8192 (0x00, 0x40).
        assert_eq!(midi_bytes(&cc(129, 0.5)).0, [0xE0, 0x00, 0x40]);
        assert_eq!(midi_bytes(&cc(129, 1.0)).0, [0xE0, 0x7f, 0x7f]);
        assert_eq!(midi_bytes(&cc(129, 0.0)).0, [0xE0, 0, 0]);
    }

    #[test]
    fn event_blocks_keep_the_slice_of_the_block_they_are_for() {
        let at = |offset, pitch| Timed {
            offset,
            event: NoteEvent::On {
                pitch,
                velocity: 0.5,
                channel: 0,
                tuning: 0.0,
            },
        };
        let events = [at(0, 36), at(100, 38), at(300, 42)];
        let mut b = EventBlock::new();
        b.fill(&events, 0, 256);
        assert_eq!(b.len(), 2);
        assert_eq!(b.midi[1].delta_frames, 100);
        assert_eq!(b.midi[1].midi_data, [0x90, 38, 64, 0]);
        assert_eq!(b.midi[0].byte_size, 32);
        assert_eq!(b.midi[0].kind, MIDI_TYPE);
        b.fill(&events, 256, 256);
        assert_eq!(b.len(), 1);
        assert_eq!(b.midi[0].delta_frames, 44);
        // The pointers point into the block itself.
        assert_eq!(b.ptrs[0], &mut b.midi[0] as *mut _);
        let p = b.as_ptr() as *const VstEventsHead;
        assert_eq!(unsafe { (*p).num_events }, 1);
        let many: Vec<Timed> = (0..MAX_EVENTS as u32 + 10)
            .map(|i| at(i % 64, 60))
            .collect();
        b.fill(&many, 0, 64);
        assert_eq!(b.len(), MAX_EVENTS);
    }

    #[test]
    fn ids_names_and_categories() {
        let id = i32::from_be_bytes(*b"ADr2");
        let cid = cid_for(id, "Addictive Drums 2");
        assert_eq!(cid.len(), 32);
        assert!(cid.starts_with("5653543241447232"), "{cid}");
        assert!(is_vst2_cid(&cid));
        assert!(is_vst2_cid(&cid.to_lowercase()));
        assert!(!is_vst2_cid("0123456789ABCDEF0123456789ABCDEF"));
        assert_eq!(cid, cid_for(id, " addictive drums 2 "));
        assert_ne!(cid, cid_for(id, "Addictive Keys"));
        assert_eq!(id_text(id), "ADr2");
        assert_eq!(id_text(0), "00000000");
        assert_eq!(
            sub_categories(2, false, "Addictive Drums 2"),
            "Instrument|Drum"
        );
        assert_eq!(sub_categories(1, true, "Pianoteq 8"), "Instrument|Synth");
        assert_eq!(sub_categories(6, false, "CSR Hall"), "Fx|Reverb");
        assert_eq!(sub_categories(0, false, "Comp"), "Fx");
        assert!(crate::protocol::named_instrument(&sub_categories(
            2, false, "x"
        )));
        assert_eq!(c_text(b"Name\0junk"), "Name");
        assert_eq!(c_text(b"\xC9cho\0"), "\u{c9}cho");
        let upper = LIB_EXT.to_uppercase();
        assert!(is_vst2_path(Path::new(&format!(r"C:\x\Y.{upper}"))));
        assert!(!is_vst2_path(Path::new(r"C:\x\Y.vst3")));
    }

    /// A tiny PE32+ file with one section and an export table naming
    /// `VSTPluginMain` and `other`.
    fn fake_dll(machine: u16, names: &[&str]) -> Vec<u8> {
        let mut f = vec![0u8; 0x400];
        f[0..2].copy_from_slice(b"MZ");
        f[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        f[0x80..0x84].copy_from_slice(b"PE\0\0");
        f[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        f[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        let opt_size = 240u16;
        f[0x94..0x96].copy_from_slice(&opt_size.to_le_bytes());
        let opt = 0x98;
        f[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        // Export directory at RVA 0x1000 (file 0x200).
        f[opt + 112..opt + 116].copy_from_slice(&0x1000u32.to_le_bytes());
        f[opt + 116..opt + 120].copy_from_slice(&0x100u32.to_le_bytes());
        let sec = opt + opt_size as usize;
        f[sec..sec + 5].copy_from_slice(b".edat");
        f[sec + 8..sec + 12].copy_from_slice(&0x200u32.to_le_bytes());
        f[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        f[sec + 16..sec + 20].copy_from_slice(&0x200u32.to_le_bytes());
        f[sec + 20..sec + 24].copy_from_slice(&0x200u32.to_le_bytes());
        let dir = 0x200;
        f[dir + 24..dir + 28].copy_from_slice(&(names.len() as u32).to_le_bytes());
        f[dir + 32..dir + 36].copy_from_slice(&0x1040u32.to_le_bytes());
        let mut at = 0x80usize;
        for (i, n) in names.iter().enumerate() {
            let p = 0x40 + i * 4;
            f[dir + p..dir + p + 4].copy_from_slice(&(0x1000 + at as u32).to_le_bytes());
            f[dir + at..dir + at + n.len()].copy_from_slice(n.as_bytes());
            at += n.len() + 1;
        }
        f
    }

    #[test]
    fn dll_exports_are_read_without_loading() {
        let dll = fake_dll(MACHINE_X64, &["VSTPluginMain", "other"]);
        let info = read_pe(&mut std::io::Cursor::new(&dll)).unwrap();
        assert_eq!(info.machine, MACHINE_X64);
        assert_eq!(info.exports, vec!["VSTPluginMain", "other"]);
        assert!(read_pe(&mut std::io::Cursor::new(b"not a dll at all".to_vec())).is_none());
        let dir = std::env::temp_dir().join(format!("af2-vst2-pe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.dll");
        std::fs::write(&p, &dll).unwrap();
        if host_machine() == MACHINE_X64 {
            assert!(probe_pe(&p).is_ok());
            assert_eq!(is_vst2_dll(&p), cfg!(windows));
        }
        std::fs::write(&p, fake_dll(MACHINE_X86, &["main"])).unwrap();
        assert!(probe_pe(&p).unwrap_err().contains("32-bit"));
        std::fs::write(&p, fake_dll(MACHINE_X64, &["DllMain"])).unwrap();
        assert!(probe_pe(&p).unwrap_err().contains("not a VST 2"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn linux_vst2_libraries_are_told_from_helpers_and_windows_dlls() {
        use crate::elf::{host_machine, tests::fake_so};
        let dir = std::env::temp_dir().join(format!("af2-vst2-so-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.so");
        std::fs::write(&p, fake_so(true, host_machine(), &["VSTPluginMain"])).unwrap();
        assert!(probe_so(&p).is_ok());
        assert_eq!(is_vst2_dll(&p), !cfg!(windows));
        std::fs::write(&p, fake_so(true, host_machine(), &["main", "x"])).unwrap();
        assert!(probe_so(&p).is_ok(), "the older entry name");
        std::fs::write(&p, fake_so(true, host_machine(), &["helper_init"])).unwrap();
        assert!(probe_so(&p).unwrap_err().contains("not a VST 2"));
        std::fs::write(&p, fake_dll(MACHINE_X64, &["VSTPluginMain"])).unwrap();
        assert!(probe_so(&p).unwrap_err().contains("not a Linux library"));
        assert!(!is_vst2_dll(&p));
        let _ = std::fs::remove_dir_all(dir);
    }
}
