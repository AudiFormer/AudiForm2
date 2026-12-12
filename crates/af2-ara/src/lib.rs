// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Raw FFI bindings to the host side of Celemony's ARA 2 API
//! (Audio Random Access), transcribed by hand from the ARA API headers,
//! release 2.3.0 (`ARAInterface.h` and `ARAVST3.h`, Apache-2.0).
//!
//! Everything lives in [`sys`] under the names the C headers use, so the
//! ARA documentation applies word for word:
//!
//! * the scalar typedefs, the 32-bit enums (as `pub type X = i32` plus
//!   `pub const` values) and the opaque `ARA_REF` / `ARA_HOST_REF` pointer
//!   types, each its own distinct pointer type as in C;
//! * every struct of `ARAInterface.h` with all of its `ARA_ADDENDUM`
//!   fields. Versioning works as in C: whoever fills a struct sets
//!   `structSize`, and whoever reads one checks `structSize` (see
//!   [`ara_implements_field!`]) before touching a field added later;
//! * the `kARA...MinSize` constants, computed the way the header's
//!   `ARA_IMPLEMENTED_STRUCT_SIZE` macro computes them
//!   ([`ara_implemented_struct_size!`]);
//! * from `ARAVST3.h`: the IIDs and vtables of `ARA::IMainFactory`,
//!   `ARA::IPlugInEntryPoint` and `ARA::IPlugInEntryPoint2`, and
//!   [`sys::kARAMainFactoryClass`].
//!
//! # Layout
//!
//! `ARAInterface.h` wraps all of its structs in `#pragma pack(push, 1)` on
//! x86 and x86-64 (kept from ARA 1 for compatibility) and in
//! `#pragma pack(push, 8)` on ARM. The structs here are therefore
//! `repr(C, packed)` on x86/x86-64 and plain `repr(C)` elsewhere (on
//! AArch64 no member needs more than 8-byte alignment, so packing to 8 is
//! the natural C layout). On x86-64 many fields are unaligned: copy fields
//! out by value or use `addr_of!` with `read_unaligned`; never take a
//! reference to a field.
//!
//! # Calling conventions
//!
//! ARA functions use `ARA_CALL`, which is `__cdecl` with MSVC and the
//! platform default elsewhere: `extern "C"` here. The VST3 COM methods use
//! `PLUGIN_API` (`__stdcall` on 32-bit Windows, the default otherwise):
//! `extern "system"`, exactly as the `vst3` crate declares its vtables.
//!
//! This crate has no dependencies and contains no logic beyond the two
//! layout helper macros; hosting code built on it lives elsewhere.

#![no_std]

/// The size in bytes a struct has when it is filled up to and including
/// `field`: the header's `ARA_IMPLEMENTED_STRUCT_SIZE(StructType, memberName)`,
/// `offsetof(StructType, memberName) + sizeof(member)`. Usable in `const`.
///
/// ```
/// use af2_ara::{ara_implemented_struct_size, sys::*};
/// assert_eq!(
///     ara_implemented_struct_size!(ARADocumentProperties, name),
///     kARADocumentPropertiesMinSize
/// );
/// ```
#[macro_export]
macro_rules! ara_implemented_struct_size {
    ($struct_type:ty, $member:ident) => {
        ::core::mem::offset_of!($struct_type, $member)
            + $crate::sys::__ara_member_size(|p: *const $struct_type| unsafe {
                ::core::ptr::addr_of!((*p).$member)
            })
    };
}

/// Whether the struct behind `ptr` was filled far enough to contain
/// `field`: the header's `ARA_IMPLEMENTS_FIELD(pointerToStruct, StructType,
/// memberName)`, `pointerToStruct->structSize > offsetof(StructType,
/// memberName)`. Must be used in an `unsafe` block, as it reads through
/// `ptr`.
#[macro_export]
macro_rules! ara_implements_field {
    ($ptr:expr, $struct_type:ty, $member:ident) => {
        ::core::ptr::addr_of!((*$ptr).structSize).read_unaligned()
            > ::core::mem::offset_of!($struct_type, $member)
    };
}

pub mod sys;
