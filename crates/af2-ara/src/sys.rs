// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.
// Transcribed from the ARA API headers 2.3.0 (ARAInterface.h, ARAVST3.h),
// Copyright (c) 2012-2025 Celemony Software GmbH, licensed under Apache-2.0.

//! The ARA 2 C API, one item per declaration in `ARAInterface.h` and
//! `ARAVST3.h`, in header order and under the header's names.
//!
//! Struct fields marked "addendum" in the docs were added after the
//! struct's first API generation (`ARA_ADDENDUM` in the header): they are
//! part of the struct, but a peer built against an older header may fill a
//! smaller `structSize` that ends before them.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use core::ffi::{c_char, c_void};
use core::marker::{PhantomData, PhantomPinned};

/// Declares an ARA struct with the header's packing: `#pragma pack(1)` on
/// x86/x86-64, `#pragma pack(8)` (natural `repr(C)`) on ARM.
macro_rules! ara_struct {
    ($(#[$m:meta])* pub struct $name:ident { $($(#[$fm:meta])* pub $f:ident : $t:ty,)* }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug)]
        #[cfg_attr(any(target_arch = "x86", target_arch = "x86_64"), repr(C, packed))]
        #[cfg_attr(not(any(target_arch = "x86", target_arch = "x86_64")), repr(C))]
        pub struct $name { $($(#[$fm])* pub $f: $t,)* }
    };
}

/// Declares opaque ref types the way `ARA_REF` / `ARA_HOST_REF` do:
/// `typedef struct XMarkupType * X;`, a pointer to an incomplete struct,
/// so each ref is its own pointer type.
macro_rules! ara_refs {
    ($($(#[$m:meta])* $name:ident => $markup:ident;)*) => {$(
        #[doc(hidden)]
        #[repr(C)]
        pub struct $markup {
            _data: [u8; 0],
            _marker: PhantomData<(*mut u8, PhantomPinned)>,
        }
        $(#[$m])*
        pub type $name = *mut $markup;
    )*};
}

/// Helper for [`ara_implemented_struct_size!`](crate::ara_implemented_struct_size):
/// the size of the member a field projection points at. The projection is
/// never called.
#[doc(hidden)]
pub const fn __ara_member_size<T, F>(_projection: fn(*const T) -> *const F) -> usize {
    core::mem::size_of::<F>()
}

// ---------------------------------------------------------------------------
// Basic constants and data types
// ---------------------------------------------------------------------------

pub type ARAByte = u8;
pub type ARAInt32 = i32;
pub type ARAInt64 = i64;
pub type ARASize = usize;
pub type ARABool = ARAInt32;
pub const kARATrue: ARABool = 1;
pub const kARAFalse: ARABool = 0;

pub type ARAUtf8Char = c_char;
pub type ARAUtf8String = *const ARAUtf8Char;
pub type ARATimePosition = f64;
pub type ARATimeDuration = f64;
pub type ARASamplePosition = ARAInt64;
pub type ARASampleCount = ARAInt64;
pub type ARAQuarterPosition = f64;
pub type ARAQuarterDuration = f64;
pub type ARASampleRate = f64;
pub type ARAChannelCount = ARAInt32;

/// Addendum 2.0 Final.
pub type ARAChannelArrangementDataType = ARAInt32;
pub const kARAChannelArrangementUndefined: ARAChannelArrangementDataType = 0;
pub const kARAChannelArrangementVST3SpeakerArrangement: ARAChannelArrangementDataType = 1;
pub const kARAChannelArrangementCoreAudioChannelLayout: ARAChannelArrangementDataType = 2;
pub const kARAChannelArrangementAAXStemFormat: ARAChannelArrangementDataType = 3;
pub const kARAChannelArrangementCLAPChannelMap: ARAChannelArrangementDataType = 4;
pub const kARAChannelArrangementCLAPAmbisonicInfo: ARAChannelArrangementDataType = 5;

ara_struct! {
    /// Addendum 2.0 Draft. sRGB color, components 0.0 to 1.0.
    pub struct ARAColor {
        pub r: f32,
        pub g: f32,
        pub b: f32,
    }
}

pub type ARAPersistentID = *const c_char;

// ---------------------------------------------------------------------------
// Versioning support
// ---------------------------------------------------------------------------

pub type ARAAPIGeneration = ARAInt32;
/// Not available on ARM.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const kARAAPIGeneration_1_0_Draft: ARAAPIGeneration = 1;
/// Not available on ARM.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const kARAAPIGeneration_1_0_Final: ARAAPIGeneration = 2;
/// Not available on ARM.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub const kARAAPIGeneration_2_0_Draft: ARAAPIGeneration = 3;
pub const kARAAPIGeneration_2_0_Final: ARAAPIGeneration = 4;
pub const kARAAPIGeneration_2_X_Draft: ARAAPIGeneration = 5;
pub const kARAAPIGeneration_2_3_Final: ARAAPIGeneration = 6;

// ---------------------------------------------------------------------------
// Debugging support
// ---------------------------------------------------------------------------

pub type ARAAssertCategory = ARAInt32;
pub const kARAAssertUnspecified: ARAAssertCategory = 0;
pub const kARAAssertInvalidArgument: ARAAssertCategory = -1;
pub const kARAAssertInvalidState: ARAAssertCategory = -2;
pub const kARAAssertInvalidThread: ARAAssertCategory = -3;

pub type ARAAssertFunction = Option<
    unsafe extern "C" fn(
        category: ARAAssertCategory,
        problematicArgument: *const c_void,
        diagnosis: *const c_char,
    ),
>;

// ---------------------------------------------------------------------------
// Model graph objects
// ---------------------------------------------------------------------------

ara_refs! {
    ARAMusicalContextRef => ARAMusicalContextRefMarkupType;
    ARAMusicalContextHostRef => ARAMusicalContextHostRefMarkupType;
    /// Addendum 2.0 Draft.
    ARARegionSequenceRef => ARARegionSequenceRefMarkupType;
    /// Addendum 2.0 Draft.
    ARARegionSequenceHostRef => ARARegionSequenceHostRefMarkupType;
    ARAAudioSourceRef => ARAAudioSourceRefMarkupType;
    ARAAudioSourceHostRef => ARAAudioSourceHostRefMarkupType;
    ARAAudioModificationRef => ARAAudioModificationRefMarkupType;
    ARAAudioModificationHostRef => ARAAudioModificationHostRefMarkupType;
    ARAPlaybackRegionRef => ARAPlaybackRegionRefMarkupType;
    ARAPlaybackRegionHostRef => ARAPlaybackRegionHostRefMarkupType;
}

ara_struct! {
    pub struct ARADocumentProperties {
        pub structSize: ARASize,
        pub name: ARAUtf8String,
    }
}
pub const kARADocumentPropertiesMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARADocumentProperties, name);

ara_struct! {
    pub struct ARAMusicalContextProperties {
        pub structSize: ARASize,
        /// Addendum 2.0 Draft.
        pub name: ARAUtf8String,
        /// Addendum 2.0 Draft.
        pub orderIndex: ARAInt32,
        /// Addendum 2.0 Draft.
        pub color: *const ARAColor,
    }
}
pub const kARAMusicalContextPropertiesMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAMusicalContextProperties, structSize);

ara_struct! {
    /// Addendum 2.0 Draft.
    pub struct ARARegionSequenceProperties {
        pub structSize: ARASize,
        pub name: ARAUtf8String,
        pub orderIndex: ARAInt32,
        pub musicalContextRef: ARAMusicalContextRef,
        /// Addendum 2.0 Draft.
        pub color: *const ARAColor,
    }
}
/// Addendum 2.0 Draft.
pub const kARARegionSequencePropertiesMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARARegionSequenceProperties, musicalContextRef);

ara_struct! {
    pub struct ARAAudioSourceProperties {
        pub structSize: ARASize,
        pub name: ARAUtf8String,
        pub persistentID: ARAPersistentID,
        pub sampleCount: ARASampleCount,
        pub sampleRate: ARASampleRate,
        pub channelCount: ARAChannelCount,
        pub merits64BitSamples: ARABool,
        /// Addendum 2.0 Final.
        pub channelArrangementDataType: ARAChannelArrangementDataType,
        /// Addendum 2.0 Final.
        pub channelArrangement: *const c_void,
    }
}
pub const kARAAudioSourcePropertiesMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAAudioSourceProperties, merits64BitSamples);

ara_struct! {
    pub struct ARAAudioModificationProperties {
        pub structSize: ARASize,
        pub name: ARAUtf8String,
        pub persistentID: ARAPersistentID,
    }
}
pub const kARAAudioModificationPropertiesMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAAudioModificationProperties, persistentID);

pub type ARAPlaybackTransformationFlags = ARAInt32;
pub const kARAPlaybackTransformationNoChanges: ARAPlaybackTransformationFlags = 0;
pub const kARAPlaybackTransformationTimestretch: ARAPlaybackTransformationFlags = 1 << 0;
pub const kARAPlaybackTransformationTimestretchReflectingTempo: ARAPlaybackTransformationFlags =
    1 << 1;
/// Addendum 2.0 Draft.
pub const kARAPlaybackTransformationContentBasedFadeAtTail: ARAPlaybackTransformationFlags = 1 << 2;
/// Addendum 2.0 Draft.
pub const kARAPlaybackTransformationContentBasedFadeAtHead: ARAPlaybackTransformationFlags = 1 << 3;
/// Addendum 2.0 Draft.
pub const kARAPlaybackTransformationContentBasedFades: ARAPlaybackTransformationFlags =
    kARAPlaybackTransformationContentBasedFadeAtHead
        | kARAPlaybackTransformationContentBasedFadeAtTail;

ara_struct! {
    pub struct ARAPlaybackRegionProperties {
        pub structSize: ARASize,
        pub transformationFlags: ARAPlaybackTransformationFlags,
        pub startInModificationTime: ARATimePosition,
        pub durationInModificationTime: ARATimeDuration,
        pub startInPlaybackTime: ARATimePosition,
        pub durationInPlaybackTime: ARATimeDuration,
        /// Deprecated as of 2.0 Draft (still part of the struct).
        pub musicalContextRef: ARAMusicalContextRef,
        /// Addendum 2.0 Draft.
        pub regionSequenceRef: ARARegionSequenceRef,
        /// Addendum 2.0 Draft.
        pub name: ARAUtf8String,
        /// Addendum 2.0 Draft.
        pub color: *const ARAColor,
    }
}
pub const kARAPlaybackRegionPropertiesMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAPlaybackRegionProperties, musicalContextRef);

// ---------------------------------------------------------------------------
// Content reading
// ---------------------------------------------------------------------------

pub type ARAContentUpdateFlags = ARAInt32;
pub const kARAContentUpdateEverythingChanged: ARAContentUpdateFlags = 0;
pub const kARAContentUpdateSignalScopeRemainsUnchanged: ARAContentUpdateFlags = 1 << 0;
pub const kARAContentUpdateNoteScopeRemainsUnchanged: ARAContentUpdateFlags = 1 << 1;
pub const kARAContentUpdateTimingScopeRemainsUnchanged: ARAContentUpdateFlags = 1 << 2;
/// Addendum 2.0 Final.
pub const kARAContentUpdateTuningScopeRemainsUnchanged: ARAContentUpdateFlags = 1 << 3;
/// Addendum 2.0 Final.
pub const kARAContentUpdateHarmonicScopeRemainsUnchanged: ARAContentUpdateFlags = 1 << 4;

ara_refs! {
    ARAContentReaderRef => ARAContentReaderRefMarkupType;
    ARAContentReaderHostRef => ARAContentReaderHostRefMarkupType;
}

pub type ARAContentType = ARAInt32;
/// Events are [`ARAContentNote`].
pub const kARAContentTypeNotes: ARAContentType = 10;
/// Events are [`ARAContentTempoEntry`].
pub const kARAContentTypeTempoEntries: ARAContentType = 20;
/// Events are [`ARAContentBarSignature`].
pub const kARAContentTypeBarSignatures: ARAContentType = 21;
/// Addendum 2.0 Final. Events are [`ARAContentTuning`].
pub const kARAContentTypeStaticTuning: ARAContentType = 31;
/// Addendum 2.0 Final. Events are [`ARAContentKeySignature`].
pub const kARAContentTypeKeySignatures: ARAContentType = 42;
/// Addendum 2.0 Final. Events are [`ARAContentChord`].
pub const kARAContentTypeSheetChords: ARAContentType = 45;

ara_struct! {
    pub struct ARAContentTimeRange {
        pub start: ARATimePosition,
        pub duration: ARATimeDuration,
    }
}

pub type ARAContentGrade = ARAInt32;
pub const kARAContentGradeInitial: ARAContentGrade = 0;
pub const kARAContentGradeDetected: ARAContentGrade = 1;
pub const kARAContentGradeAdjusted: ARAContentGrade = 2;
pub const kARAContentGradeApproved: ARAContentGrade = 3;

ara_struct! {
    pub struct ARAContentTempoEntry {
        pub timePosition: ARATimePosition,
        pub quarterPosition: ARAQuarterPosition,
    }
}

ara_struct! {
    pub struct ARAContentBarSignature {
        pub numerator: ARAInt32,
        pub denominator: ARAInt32,
        pub position: ARAQuarterPosition,
    }
}

pub type ARAPitchNumber = ARAInt32;
pub const kARAInvalidPitchNumber: ARAPitchNumber = i32::MIN;
pub const kARAInvalidFrequency: f32 = 0.0;
pub const kARADefaultConcertPitchFrequency: f32 = 440.0;

ara_struct! {
    pub struct ARAContentNote {
        pub frequency: f32,
        pub pitchNumber: ARAPitchNumber,
        pub volume: f32,
        pub startPosition: ARATimePosition,
        pub attackDuration: ARATimeDuration,
        pub noteDuration: ARATimeDuration,
        pub signalDuration: ARATimeDuration,
    }
}

/// Addendum 2.0 Final.
pub type ARACircleOfFifthsIndex = ARAInt32;

ara_struct! {
    /// Addendum 2.0 Final.
    pub struct ARAContentTuning {
        pub concertPitchFrequency: f32,
        pub root: ARACircleOfFifthsIndex,
        pub tunings: [f32; 12],
        pub name: ARAUtf8String,
    }
}

/// Addendum 2.0 Final.
pub type ARAKeySignatureIntervalUsage = ARAByte;
/// Addendum 2.0 Final.
pub const kARAKeySignatureIntervalUnused: ARAKeySignatureIntervalUsage = 0x00;
/// Addendum 2.0 Final.
pub const kARAKeySignatureIntervalUsed: ARAKeySignatureIntervalUsage = 0xFF;

ara_struct! {
    /// Addendum 2.0 Final.
    pub struct ARAContentKeySignature {
        pub root: ARACircleOfFifthsIndex,
        pub intervals: [ARAKeySignatureIntervalUsage; 12],
        pub name: ARAUtf8String,
        pub position: ARAQuarterPosition,
    }
}

pub type ARAChordIntervalUsage = ARAByte;
/// Addendum 2.0 Final.
pub const kARAChordDiatonicDegree1: ARAChordIntervalUsage = 0x01;
/// Addendum 2.0 Final.
pub const kARAChordDiatonicDegree2: ARAChordIntervalUsage = 0x02;
/// Addendum 2.0 Final.
pub const kARAChordDiatonicDegree3: ARAChordIntervalUsage = 0x03;
/// Addendum 2.0 Final.
pub const kARAChordDiatonicDegree4: ARAChordIntervalUsage = 0x04;
/// Addendum 2.0 Final.
pub const kARAChordDiatonicDegree5: ARAChordIntervalUsage = 0x05;
/// Addendum 2.0 Final.
pub const kARAChordDiatonicDegree6: ARAChordIntervalUsage = 0x06;
/// Addendum 2.0 Final.
pub const kARAChordDiatonicDegree7: ARAChordIntervalUsage = 0x07;
/// Addendum 2.0 Final.
pub const kARAChordDiatonicDegree9: ARAChordIntervalUsage = 0x09;
/// Addendum 2.0 Final.
pub const kARAChordDiatonicDegree11: ARAChordIntervalUsage = 0x0B;
/// Addendum 2.0 Final.
pub const kARAChordDiatonicDegree13: ARAChordIntervalUsage = 0x0D;
/// Addendum 2.0 Final.
pub const kARAChordIntervalUsed: ARAChordIntervalUsage = 0xFF;
/// Addendum 2.0 Final.
pub const kARAChordIntervalUnused: ARAChordIntervalUsage = 0x00;

ara_struct! {
    /// Addendum 2.0 Final.
    pub struct ARAContentChord {
        pub root: ARACircleOfFifthsIndex,
        pub bass: ARACircleOfFifthsIndex,
        pub intervals: [ARAChordIntervalUsage; 12],
        pub name: ARAUtf8String,
        pub position: ARAQuarterPosition,
    }
}

// ---------------------------------------------------------------------------
// Host side controller interfaces (implemented by the host)
// ---------------------------------------------------------------------------

ara_refs! {
    ARAAudioAccessControllerHostRef => ARAAudioAccessControllerHostRefMarkupType;
    ARAAudioReaderHostRef => ARAAudioReaderHostRefMarkupType;
}

ara_struct! {
    pub struct ARAAudioAccessControllerInterface {
        pub structSize: ARASize,
        pub createAudioReaderForSource: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAAudioAccessControllerHostRef,
                audioSourceHostRef: ARAAudioSourceHostRef,
                use64BitSamples: ARABool,
            ) -> ARAAudioReaderHostRef,
        >,
        /// `buffers` is `void * const buffers[]`: one pointer per channel.
        pub readAudioSamples: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAAudioAccessControllerHostRef,
                audioReaderHostRef: ARAAudioReaderHostRef,
                samplePosition: ARASamplePosition,
                samplesPerChannel: ARASampleCount,
                buffers: *const *mut c_void,
            ) -> ARABool,
        >,
        pub destroyAudioReader: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAAudioAccessControllerHostRef,
                audioReaderHostRef: ARAAudioReaderHostRef,
            ),
        >,
    }
}
pub const kARAAudioAccessControllerInterfaceMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAAudioAccessControllerInterface, destroyAudioReader);

ara_refs! {
    ARAArchivingControllerHostRef => ARAArchivingControllerHostRefMarkupType;
    ARAArchiveReaderHostRef => ARAArchiveReaderHostRefMarkupType;
    ARAArchiveWriterHostRef => ARAArchiveWriterHostRefMarkupType;
}

ara_struct! {
    pub struct ARAArchivingControllerInterface {
        pub structSize: ARASize,
        pub getArchiveSize: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAArchivingControllerHostRef,
                archiveReaderHostRef: ARAArchiveReaderHostRef,
            ) -> ARASize,
        >,
        pub readBytesFromArchive: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAArchivingControllerHostRef,
                archiveReaderHostRef: ARAArchiveReaderHostRef,
                position: ARASize,
                length: ARASize,
                buffer: *mut ARAByte,
            ) -> ARABool,
        >,
        pub writeBytesToArchive: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAArchivingControllerHostRef,
                archiveWriterHostRef: ARAArchiveWriterHostRef,
                position: ARASize,
                length: ARASize,
                buffer: *const ARAByte,
            ) -> ARABool,
        >,
        pub notifyDocumentArchivingProgress: Option<
            unsafe extern "C" fn(controllerHostRef: ARAArchivingControllerHostRef, value: f32),
        >,
        pub notifyDocumentUnarchivingProgress: Option<
            unsafe extern "C" fn(controllerHostRef: ARAArchivingControllerHostRef, value: f32),
        >,
        /// Addendum 2.0 Final.
        pub getDocumentArchiveID: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAArchivingControllerHostRef,
                archiveReaderHostRef: ARAArchiveReaderHostRef,
            ) -> ARAPersistentID,
        >,
    }
}
pub const kARAArchivingControllerInterfaceMinSize: ARASize = crate::ara_implemented_struct_size!(
    ARAArchivingControllerInterface,
    notifyDocumentUnarchivingProgress
);

ara_refs! {
    ARAContentAccessControllerHostRef => ARAContentAccessControllerHostRefMarkupType;
}

ara_struct! {
    pub struct ARAContentAccessControllerInterface {
        pub structSize: ARASize,
        pub isMusicalContextContentAvailable: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAContentAccessControllerHostRef,
                musicalContextHostRef: ARAMusicalContextHostRef,
                contentType: ARAContentType,
            ) -> ARABool,
        >,
        pub getMusicalContextContentGrade: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAContentAccessControllerHostRef,
                musicalContextHostRef: ARAMusicalContextHostRef,
                contentType: ARAContentType,
            ) -> ARAContentGrade,
        >,
        pub createMusicalContextContentReader: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAContentAccessControllerHostRef,
                musicalContextHostRef: ARAMusicalContextHostRef,
                contentType: ARAContentType,
                range: *const ARAContentTimeRange,
            ) -> ARAContentReaderHostRef,
        >,
        pub isAudioSourceContentAvailable: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAContentAccessControllerHostRef,
                audioSourceHostRef: ARAAudioSourceHostRef,
                contentType: ARAContentType,
            ) -> ARABool,
        >,
        pub getAudioSourceContentGrade: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAContentAccessControllerHostRef,
                audioSourceHostRef: ARAAudioSourceHostRef,
                contentType: ARAContentType,
            ) -> ARAContentGrade,
        >,
        pub createAudioSourceContentReader: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAContentAccessControllerHostRef,
                audioSourceHostRef: ARAAudioSourceHostRef,
                contentType: ARAContentType,
                range: *const ARAContentTimeRange,
            ) -> ARAContentReaderHostRef,
        >,
        pub getContentReaderEventCount: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAContentAccessControllerHostRef,
                contentReaderHostRef: ARAContentReaderHostRef,
            ) -> ARAInt32,
        >,
        pub getContentReaderDataForEvent: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAContentAccessControllerHostRef,
                contentReaderHostRef: ARAContentReaderHostRef,
                eventIndex: ARAInt32,
            ) -> *const c_void,
        >,
        pub destroyContentReader: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAContentAccessControllerHostRef,
                contentReaderHostRef: ARAContentReaderHostRef,
            ),
        >,
    }
}
pub const kARAContentAccessControllerInterfaceMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAContentAccessControllerInterface, destroyContentReader);

ara_refs! {
    ARAModelUpdateControllerHostRef => ARAModelUpdateControllerHostRefMarkupType;
}

pub type ARAAnalysisProgressState = ARAInt32;
pub const kARAAnalysisProgressStarted: ARAAnalysisProgressState = 0;
pub const kARAAnalysisProgressUpdated: ARAAnalysisProgressState = 1;
pub const kARAAnalysisProgressCompleted: ARAAnalysisProgressState = 2;

ara_struct! {
    pub struct ARAModelUpdateControllerInterface {
        pub structSize: ARASize,
        pub notifyAudioSourceAnalysisProgress: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAModelUpdateControllerHostRef,
                audioSourceHostRef: ARAAudioSourceHostRef,
                state: ARAAnalysisProgressState,
                value: f32,
            ),
        >,
        pub notifyAudioSourceContentChanged: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAModelUpdateControllerHostRef,
                audioSourceHostRef: ARAAudioSourceHostRef,
                range: *const ARAContentTimeRange,
                flags: ARAContentUpdateFlags,
            ),
        >,
        pub notifyAudioModificationContentChanged: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAModelUpdateControllerHostRef,
                audioModificationHostRef: ARAAudioModificationHostRef,
                range: *const ARAContentTimeRange,
                flags: ARAContentUpdateFlags,
            ),
        >,
        /// Addendum 2.0 Draft.
        pub notifyPlaybackRegionContentChanged: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAModelUpdateControllerHostRef,
                playbackRegionHostRef: ARAPlaybackRegionHostRef,
                range: *const ARAContentTimeRange,
                flags: ARAContentUpdateFlags,
            ),
        >,
        /// Addendum 2.3 Final.
        pub notifyDocumentDataChanged:
            Option<unsafe extern "C" fn(controllerHostRef: ARAModelUpdateControllerHostRef)>,
    }
}
pub const kARAModelUpdateControllerInterfaceMinSize: ARASize = crate::ara_implemented_struct_size!(
    ARAModelUpdateControllerInterface,
    notifyAudioModificationContentChanged
);

ara_refs! {
    ARAPlaybackControllerHostRef => ARAPlaybackControllerHostRefMarkupType;
}

ara_struct! {
    pub struct ARAPlaybackControllerInterface {
        pub structSize: ARASize,
        pub requestStartPlayback:
            Option<unsafe extern "C" fn(controllerHostRef: ARAPlaybackControllerHostRef)>,
        pub requestStopPlayback:
            Option<unsafe extern "C" fn(controllerHostRef: ARAPlaybackControllerHostRef)>,
        pub requestSetPlaybackPosition: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAPlaybackControllerHostRef,
                timePosition: ARATimePosition,
            ),
        >,
        pub requestSetCycleRange: Option<
            unsafe extern "C" fn(
                controllerHostRef: ARAPlaybackControllerHostRef,
                startTime: ARATimePosition,
                duration: ARATimeDuration,
            ),
        >,
        pub requestEnableCycle: Option<
            unsafe extern "C" fn(controllerHostRef: ARAPlaybackControllerHostRef, enable: ARABool),
        >,
    }
}
pub const kARAPlaybackControllerInterfaceMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAPlaybackControllerInterface, requestEnableCycle);

ara_struct! {
    /// The host's side of a document controller: its five controller
    /// interfaces, each with the host ref passed back on every call.
    pub struct ARADocumentControllerHostInstance {
        pub structSize: ARASize,
        pub audioAccessControllerHostRef: ARAAudioAccessControllerHostRef,
        pub audioAccessControllerInterface: *const ARAAudioAccessControllerInterface,
        pub archivingControllerHostRef: ARAArchivingControllerHostRef,
        pub archivingControllerInterface: *const ARAArchivingControllerInterface,
        pub contentAccessControllerHostRef: ARAContentAccessControllerHostRef,
        pub contentAccessControllerInterface: *const ARAContentAccessControllerInterface,
        pub modelUpdateControllerHostRef: ARAModelUpdateControllerHostRef,
        pub modelUpdateControllerInterface: *const ARAModelUpdateControllerInterface,
        pub playbackControllerHostRef: ARAPlaybackControllerHostRef,
        pub playbackControllerInterface: *const ARAPlaybackControllerInterface,
    }
}
pub const kARADocumentControllerHostInstanceMinSize: ARASize = crate::ara_implemented_struct_size!(
    ARADocumentControllerHostInstance,
    playbackControllerInterface
);

// ---------------------------------------------------------------------------
// Plug-in side controller interfaces and factory (implemented by the plug-in)
// ---------------------------------------------------------------------------

ara_struct! {
    /// Addendum 2.0 Final.
    pub struct ARARestoreObjectsFilter {
        pub structSize: ARASize,
        pub documentData: ARABool,
        pub audioSourceIDsCount: ARASize,
        pub audioSourceArchiveIDs: *const ARAPersistentID,
        pub audioSourceCurrentIDs: *const ARAPersistentID,
        pub audioModificationIDsCount: ARASize,
        pub audioModificationArchiveIDs: *const ARAPersistentID,
        pub audioModificationCurrentIDs: *const ARAPersistentID,
    }
}
/// Addendum 2.0 Final.
pub const kARARestoreObjectsFilterMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARARestoreObjectsFilter, audioModificationCurrentIDs);

ara_struct! {
    /// Addendum 2.0 Final.
    pub struct ARAStoreObjectsFilter {
        pub structSize: ARASize,
        pub documentData: ARABool,
        pub audioSourceRefsCount: ARASize,
        pub audioSourceRefs: *const ARAAudioSourceRef,
        pub audioModificationRefsCount: ARASize,
        pub audioModificationRefs: *const ARAAudioModificationRef,
    }
}
/// Addendum 2.0 Final.
pub const kARAStoreObjectsFilterMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAStoreObjectsFilter, audioModificationRefs);

ara_struct! {
    /// Addendum 2.0 Final.
    pub struct ARAProcessingAlgorithmProperties {
        pub structSize: ARASize,
        pub persistentID: ARAPersistentID,
        pub name: ARAUtf8String,
    }
}
/// Addendum 2.0 Final.
pub const kARAProcessingAlgorithmPropertiesMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAProcessingAlgorithmProperties, name);

ara_refs! {
    ARADocumentControllerRef => ARADocumentControllerRefMarkupType;
}

ara_struct! {
    /// The plug-in's document controller: 54 function pointers after
    /// `structSize`. Up to and including `destroyContentReader` is the
    /// required minimum ([`kARADocumentControllerInterfaceMinSize`]).
    pub struct ARADocumentControllerInterface {
        pub structSize: ARASize,
        // 1
        pub destroyDocumentController:
            Option<unsafe extern "C" fn(controllerRef: ARADocumentControllerRef)>,
        // 2
        pub getFactory:
            Option<unsafe extern "C" fn(controllerRef: ARADocumentControllerRef) -> *const ARAFactory>,
        // 3
        pub beginEditing: Option<unsafe extern "C" fn(controllerRef: ARADocumentControllerRef)>,
        // 4
        pub endEditing: Option<unsafe extern "C" fn(controllerRef: ARADocumentControllerRef)>,
        // 5
        pub notifyModelUpdates: Option<unsafe extern "C" fn(controllerRef: ARADocumentControllerRef)>,
        // 6
        /// Deprecated as of 2.0 Final.
        pub beginRestoringDocumentFromArchive: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                archiveReaderHostRef: ARAArchiveReaderHostRef,
            ) -> ARABool,
        >,
        // 7
        /// Deprecated as of 2.0 Final.
        pub endRestoringDocumentFromArchive: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                archiveReaderHostRef: ARAArchiveReaderHostRef,
            ) -> ARABool,
        >,
        // 8
        /// Deprecated as of 2.0 Final.
        pub storeDocumentToArchive: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                archiveWriterHostRef: ARAArchiveWriterHostRef,
            ) -> ARABool,
        >,
        // 9
        pub updateDocumentProperties: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                properties: *const ARADocumentProperties,
            ),
        >,
        // 10
        pub createMusicalContext: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                hostRef: ARAMusicalContextHostRef,
                properties: *const ARAMusicalContextProperties,
            ) -> ARAMusicalContextRef,
        >,
        // 11
        pub updateMusicalContextProperties: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                musicalContextRef: ARAMusicalContextRef,
                properties: *const ARAMusicalContextProperties,
            ),
        >,
        // 12
        pub updateMusicalContextContent: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                musicalContextRef: ARAMusicalContextRef,
                range: *const ARAContentTimeRange,
                flags: ARAContentUpdateFlags,
            ),
        >,
        // 13
        pub destroyMusicalContext: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                musicalContextRef: ARAMusicalContextRef,
            ),
        >,
        // 14
        pub createAudioSource: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                hostRef: ARAAudioSourceHostRef,
                properties: *const ARAAudioSourceProperties,
            ) -> ARAAudioSourceRef,
        >,
        // 15
        pub updateAudioSourceProperties: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioSourceRef: ARAAudioSourceRef,
                properties: *const ARAAudioSourceProperties,
            ),
        >,
        // 16
        pub updateAudioSourceContent: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioSourceRef: ARAAudioSourceRef,
                range: *const ARAContentTimeRange,
                flags: ARAContentUpdateFlags,
            ),
        >,
        // 17
        pub enableAudioSourceSamplesAccess: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioSourceRef: ARAAudioSourceRef,
                enable: ARABool,
            ),
        >,
        // 18
        pub deactivateAudioSourceForUndoHistory: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioSourceRef: ARAAudioSourceRef,
                deactivate: ARABool,
            ),
        >,
        // 19
        pub destroyAudioSource: Option<
            unsafe extern "C" fn(controllerRef: ARADocumentControllerRef, audioSourceRef: ARAAudioSourceRef),
        >,
        // 20
        pub createAudioModification: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioSourceRef: ARAAudioSourceRef,
                hostRef: ARAAudioModificationHostRef,
                properties: *const ARAAudioModificationProperties,
            ) -> ARAAudioModificationRef,
        >,
        // 21
        pub cloneAudioModification: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioModificationRef: ARAAudioModificationRef,
                hostRef: ARAAudioModificationHostRef,
                properties: *const ARAAudioModificationProperties,
            ) -> ARAAudioModificationRef,
        >,
        // 22
        pub updateAudioModificationProperties: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioModificationRef: ARAAudioModificationRef,
                properties: *const ARAAudioModificationProperties,
            ),
        >,
        // 23
        pub deactivateAudioModificationForUndoHistory: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioModificationRef: ARAAudioModificationRef,
                deactivate: ARABool,
            ),
        >,
        // 24
        pub destroyAudioModification: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioModificationRef: ARAAudioModificationRef,
            ),
        >,
        // 25
        pub createPlaybackRegion: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioModificationRef: ARAAudioModificationRef,
                hostRef: ARAPlaybackRegionHostRef,
                properties: *const ARAPlaybackRegionProperties,
            ) -> ARAPlaybackRegionRef,
        >,
        // 26
        pub updatePlaybackRegionProperties: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                playbackRegionRef: ARAPlaybackRegionRef,
                properties: *const ARAPlaybackRegionProperties,
            ),
        >,
        // 27
        pub destroyPlaybackRegion: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                playbackRegionRef: ARAPlaybackRegionRef,
            ),
        >,
        // 28
        pub isAudioSourceContentAvailable: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioSourceRef: ARAAudioSourceRef,
                contentType: ARAContentType,
            ) -> ARABool,
        >,
        // 29
        pub isAudioSourceContentAnalysisIncomplete: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioSourceRef: ARAAudioSourceRef,
                contentType: ARAContentType,
            ) -> ARABool,
        >,
        // 30
        pub requestAudioSourceContentAnalysis: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioSourceRef: ARAAudioSourceRef,
                contentTypesCount: ARASize,
                contentTypes: *const ARAContentType,
            ),
        >,
        // 31
        pub getAudioSourceContentGrade: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioSourceRef: ARAAudioSourceRef,
                contentType: ARAContentType,
            ) -> ARAContentGrade,
        >,
        // 32
        pub createAudioSourceContentReader: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioSourceRef: ARAAudioSourceRef,
                contentType: ARAContentType,
                range: *const ARAContentTimeRange,
            ) -> ARAContentReaderRef,
        >,
        // 33
        pub isAudioModificationContentAvailable: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioModificationRef: ARAAudioModificationRef,
                contentType: ARAContentType,
            ) -> ARABool,
        >,
        // 34
        pub getAudioModificationContentGrade: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioModificationRef: ARAAudioModificationRef,
                contentType: ARAContentType,
            ) -> ARAContentGrade,
        >,
        // 35
        pub createAudioModificationContentReader: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioModificationRef: ARAAudioModificationRef,
                contentType: ARAContentType,
                range: *const ARAContentTimeRange,
            ) -> ARAContentReaderRef,
        >,
        // 36
        pub isPlaybackRegionContentAvailable: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                playbackRegionRef: ARAPlaybackRegionRef,
                contentType: ARAContentType,
            ) -> ARABool,
        >,
        // 37
        pub getPlaybackRegionContentGrade: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                playbackRegionRef: ARAPlaybackRegionRef,
                contentType: ARAContentType,
            ) -> ARAContentGrade,
        >,
        // 38
        pub createPlaybackRegionContentReader: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                playbackRegionRef: ARAPlaybackRegionRef,
                contentType: ARAContentType,
                range: *const ARAContentTimeRange,
            ) -> ARAContentReaderRef,
        >,
        // 39
        pub getContentReaderEventCount: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                contentReaderRef: ARAContentReaderRef,
            ) -> ARAInt32,
        >,
        // 40
        pub getContentReaderDataForEvent: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                contentReaderRef: ARAContentReaderRef,
                eventIndex: ARAInt32,
            ) -> *const c_void,
        >,
        // 41
        pub destroyContentReader: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                contentReaderRef: ARAContentReaderRef,
            ),
        >,
        // 42
        /// Addendum 2.0 Draft.
        pub createRegionSequence: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                hostRef: ARARegionSequenceHostRef,
                properties: *const ARARegionSequenceProperties,
            ) -> ARARegionSequenceRef,
        >,
        // 43
        /// Addendum 2.0 Draft.
        pub updateRegionSequenceProperties: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                regionSequenceRef: ARARegionSequenceRef,
                properties: *const ARARegionSequenceProperties,
            ),
        >,
        // 44
        /// Addendum 2.0 Draft.
        pub destroyRegionSequence: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                regionSequenceRef: ARARegionSequenceRef,
            ),
        >,
        // 45
        /// Addendum 2.0 Draft.
        pub getPlaybackRegionHeadAndTailTime: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                playbackRegionRef: ARAPlaybackRegionRef,
                headTime: *mut ARATimeDuration,
                tailTime: *mut ARATimeDuration,
            ),
        >,
        // 46
        /// Addendum 2.0 Final.
        pub restoreObjectsFromArchive: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                archiveReaderHostRef: ARAArchiveReaderHostRef,
                filter: *const ARARestoreObjectsFilter,
            ) -> ARABool,
        >,
        // 47
        /// Addendum 2.0 Final.
        pub storeObjectsToArchive: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                archiveWriterHostRef: ARAArchiveWriterHostRef,
                filter: *const ARAStoreObjectsFilter,
            ) -> ARABool,
        >,
        // 48
        /// Addendum 2.0 Final.
        pub getProcessingAlgorithmsCount:
            Option<unsafe extern "C" fn(controllerRef: ARADocumentControllerRef) -> ARAInt32>,
        // 49
        /// Addendum 2.0 Final.
        pub getProcessingAlgorithmProperties: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                algorithmIndex: ARAInt32,
            ) -> *const ARAProcessingAlgorithmProperties,
        >,
        // 50
        /// Addendum 2.0 Final.
        pub getProcessingAlgorithmForAudioSource: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioSourceRef: ARAAudioSourceRef,
            ) -> ARAInt32,
        >,
        // 51
        /// Addendum 2.0 Final.
        pub requestProcessingAlgorithmForAudioSource: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioSourceRef: ARAAudioSourceRef,
                algorithmIndex: ARAInt32,
            ),
        >,
        // 52
        /// Addendum 2.0 Final.
        pub isLicensedForCapabilities: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                runModalActivationDialogIfNeeded: ARABool,
                contentTypesCount: ARASize,
                contentTypes: *const ARAContentType,
                transformationFlags: ARAPlaybackTransformationFlags,
            ) -> ARABool,
        >,
        // 53
        /// Addendum 2.0 Final.
        pub storeAudioSourceToAudioFileChunk: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                archiveWriterHostRef: ARAArchiveWriterHostRef,
                audioSourceRef: ARAAudioSourceRef,
                documentArchiveID: *mut ARAPersistentID,
                openAutomatically: *mut ARABool,
            ) -> ARABool,
        >,
        // 54
        /// Addendum 2.0 Final.
        pub isAudioModificationPreservingAudioSourceSignal: Option<
            unsafe extern "C" fn(
                controllerRef: ARADocumentControllerRef,
                audioModificationRef: ARAAudioModificationRef,
            ) -> ARABool,
        >,
    }
}
pub const kARADocumentControllerInterfaceMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARADocumentControllerInterface, destroyContentReader);

ara_struct! {
    pub struct ARADocumentControllerInstance {
        pub structSize: ARASize,
        pub documentControllerRef: ARADocumentControllerRef,
        pub documentControllerInterface: *const ARADocumentControllerInterface,
    }
}
pub const kARADocumentControllerInstanceMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARADocumentControllerInstance, documentControllerInterface);

ara_struct! {
    pub struct ARAInterfaceConfiguration {
        pub structSize: ARASize,
        pub desiredApiGeneration: ARAAPIGeneration,
        /// `ARAAssertFunction *`: the address of the host's assert function
        /// pointer (the plug-in may read it at any time; it may hold null).
        pub assertFunctionAddress: *mut ARAAssertFunction,
    }
}
pub const kARAInterfaceConfigurationMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAInterfaceConfiguration, assertFunctionAddress);

ara_struct! {
    /// The plug-in's static ARA description and entry points, returned by
    /// `IMainFactory::getFactory` (VST3) and the other bindings.
    pub struct ARAFactory {
        pub structSize: ARASize,
        pub lowestSupportedApiGeneration: ARAAPIGeneration,
        pub highestSupportedApiGeneration: ARAAPIGeneration,
        pub factoryID: ARAPersistentID,
        pub initializeARAWithConfiguration:
            Option<unsafe extern "C" fn(config: *const ARAInterfaceConfiguration)>,
        pub uninitializeARA: Option<unsafe extern "C" fn()>,
        pub plugInName: ARAUtf8String,
        pub manufacturerName: ARAUtf8String,
        pub informationURL: ARAUtf8String,
        pub version: ARAUtf8String,
        pub createDocumentControllerWithDocument: Option<
            unsafe extern "C" fn(
                hostInstance: *const ARADocumentControllerHostInstance,
                properties: *const ARADocumentProperties,
            ) -> *const ARADocumentControllerInstance,
        >,
        pub documentArchiveID: ARAPersistentID,
        pub compatibleDocumentArchiveIDsCount: ARASize,
        pub compatibleDocumentArchiveIDs: *const ARAPersistentID,
        pub analyzeableContentTypesCount: ARASize,
        pub analyzeableContentTypes: *const ARAContentType,
        pub supportedPlaybackTransformationFlags: ARAPlaybackTransformationFlags,
        /// Addendum 2.0 Final.
        pub supportsStoringAudioFileChunks: ARABool,
    }
}
pub const kARAFactoryMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAFactory, supportedPlaybackTransformationFlags);

pub type ARAPlugInInstanceRoleFlags = ARAInt32;
pub const kARAPlaybackRendererRole: ARAPlugInInstanceRoleFlags = 1 << 0;
pub const kARAEditorRendererRole: ARAPlugInInstanceRoleFlags = 1 << 1;
pub const kARAEditorViewRole: ARAPlugInInstanceRoleFlags = 1 << 2;

ara_refs! {
    /// Addendum 2.0 Draft.
    ARAPlaybackRendererRef => ARAPlaybackRendererRefMarkupType;
}

ara_struct! {
    /// Addendum 2.0 Draft.
    pub struct ARAPlaybackRendererInterface {
        pub structSize: ARASize,
        pub addPlaybackRegion: Option<
            unsafe extern "C" fn(
                playbackRendererRef: ARAPlaybackRendererRef,
                playbackRegionRef: ARAPlaybackRegionRef,
            ),
        >,
        pub removePlaybackRegion: Option<
            unsafe extern "C" fn(
                playbackRendererRef: ARAPlaybackRendererRef,
                playbackRegionRef: ARAPlaybackRegionRef,
            ),
        >,
    }
}
/// Addendum 2.0 Draft.
pub const kARAPlaybackRendererInterfaceMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAPlaybackRendererInterface, removePlaybackRegion);

ara_refs! {
    /// Addendum 2.0 Draft.
    ARAEditorRendererRef => ARAEditorRendererRefMarkupType;
}

ara_struct! {
    /// Addendum 2.0 Draft.
    pub struct ARAEditorRendererInterface {
        pub structSize: ARASize,
        pub addPlaybackRegion: Option<
            unsafe extern "C" fn(
                editorRendererRef: ARAEditorRendererRef,
                playbackRegionRef: ARAPlaybackRegionRef,
            ),
        >,
        pub removePlaybackRegion: Option<
            unsafe extern "C" fn(
                editorRendererRef: ARAEditorRendererRef,
                playbackRegionRef: ARAPlaybackRegionRef,
            ),
        >,
        pub addRegionSequence: Option<
            unsafe extern "C" fn(
                editorRendererRef: ARAEditorRendererRef,
                regionSequenceRef: ARARegionSequenceRef,
            ),
        >,
        pub removeRegionSequence: Option<
            unsafe extern "C" fn(
                editorRendererRef: ARAEditorRendererRef,
                regionSequenceRef: ARARegionSequenceRef,
            ),
        >,
    }
}
/// Addendum 2.0 Draft.
pub const kARAEditorRendererInterfaceMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAEditorRendererInterface, removeRegionSequence);

ara_struct! {
    pub struct ARAViewSelection {
        pub structSize: ARASize,
        pub playbackRegionRefsCount: ARASize,
        pub playbackRegionRefs: *const ARAPlaybackRegionRef,
        pub regionSequenceRefsCount: ARASize,
        pub regionSequenceRefs: *const ARARegionSequenceRef,
        pub timeRange: *const ARAContentTimeRange,
    }
}
pub const kARAViewSelectionMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAViewSelection, timeRange);

ara_refs! {
    /// Addendum 2.0 Draft.
    ARAEditorViewRef => ARAEditorViewRefMarkupType;
}

ara_struct! {
    /// Addendum 2.0 Draft.
    pub struct ARAEditorViewInterface {
        pub structSize: ARASize,
        pub notifySelection: Option<
            unsafe extern "C" fn(editorViewRef: ARAEditorViewRef, selection: *const ARAViewSelection),
        >,
        pub notifyHideRegionSequences: Option<
            unsafe extern "C" fn(
                editorViewRef: ARAEditorViewRef,
                regionSequenceRefsCount: ARASize,
                regionSequenceRefs: *const ARARegionSequenceRef,
            ),
        >,
    }
}
/// Addendum 2.0 Draft.
pub const kARAEditorViewInterfaceMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAEditorViewInterface, notifyHideRegionSequences);

ara_refs! {
    /// Deprecated as of 2.0 Draft.
    ARAPlugInExtensionRef => ARAPlugInExtensionRefMarkupType;
}

ara_struct! {
    /// Deprecated as of 2.0 Draft (ARA 1 style binding).
    pub struct ARAPlugInExtensionInterface {
        pub structSize: ARASize,
        pub setPlaybackRegion: Option<
            unsafe extern "C" fn(
                plugInExtensionRef: ARAPlugInExtensionRef,
                playbackRegionRef: ARAPlaybackRegionRef,
            ),
        >,
        pub removePlaybackRegion: Option<
            unsafe extern "C" fn(
                plugInExtensionRef: ARAPlugInExtensionRef,
                playbackRegionRef: ARAPlaybackRegionRef,
            ),
        >,
    }
}
/// Deprecated as of 2.0 Draft.
pub const kARAPlugInExtensionInterfaceMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAPlugInExtensionInterface, removePlaybackRegion);

ara_struct! {
    /// What a plug-in instance returns when bound to a document controller
    /// (`IPlugInEntryPoint2::bindToDocumentControllerWithRoles`): one
    /// ref + interface pair per role. Pairs for roles not assigned are null.
    pub struct ARAPlugInExtensionInstance {
        pub structSize: ARASize,
        /// Deprecated as of 2.0 Draft.
        pub plugInExtensionRef: ARAPlugInExtensionRef,
        /// Deprecated as of 2.0 Draft.
        pub plugInExtensionInterface: *const ARAPlugInExtensionInterface,
        pub playbackRendererRef: ARAPlaybackRendererRef,
        pub playbackRendererInterface: *const ARAPlaybackRendererInterface,
        pub editorRendererRef: ARAEditorRendererRef,
        pub editorRendererInterface: *const ARAEditorRendererInterface,
        pub editorViewRef: ARAEditorViewRef,
        pub editorViewInterface: *const ARAEditorViewInterface,
    }
}
pub const kARAPlugInExtensionInstanceMinSize: ARASize =
    crate::ara_implemented_struct_size!(ARAPlugInExtensionInstance, plugInExtensionInterface);

// ---------------------------------------------------------------------------
// ARAVST3.h: the VST3 binding (COM interfaces on the plug-in's factory and
// component)
// ---------------------------------------------------------------------------

/// VST3 `TUID`: 16 bytes, as in the `vst3` crate (`[c_char; 16]`).
pub type TUID = [c_char; 16];
/// VST3 `tresult`.
pub type tresult = i32;

/// The VST 3 SDK's `INLINE_UID(l1, l2, l3, l4)` as `DECLARE_CLASS_IID`
/// uses it. With `COM_COMPATIBLE` (Windows) the first 8 bytes are a
/// little-endian GUID (`Data1` u32, `Data2`/`Data3` u16), elsewhere all
/// four words are big-endian. Same as `vst3::Steinberg::uid` (vst3 0.3).
pub const fn vst3_uid(a: u32, b: u32, c: u32, d: u32) -> TUID {
    #[cfg(target_os = "windows")]
    let bytes: [u8; 16] = [
        a as u8,
        (a >> 8) as u8,
        (a >> 16) as u8,
        (a >> 24) as u8,
        (b >> 16) as u8,
        (b >> 24) as u8,
        b as u8,
        (b >> 8) as u8,
        (c >> 24) as u8,
        (c >> 16) as u8,
        (c >> 8) as u8,
        c as u8,
        (d >> 24) as u8,
        (d >> 16) as u8,
        (d >> 8) as u8,
        d as u8,
    ];
    #[cfg(not(target_os = "windows"))]
    let bytes: [u8; 16] = [
        (a >> 24) as u8,
        (a >> 16) as u8,
        (a >> 8) as u8,
        a as u8,
        (b >> 24) as u8,
        (b >> 16) as u8,
        (b >> 8) as u8,
        b as u8,
        (c >> 24) as u8,
        (c >> 16) as u8,
        (c >> 8) as u8,
        c as u8,
        (d >> 24) as u8,
        (d >> 16) as u8,
        (d >> 8) as u8,
        d as u8,
    ];
    let mut tuid: TUID = [0; 16];
    let mut i = 0;
    while i < 16 {
        tuid[i] = bytes[i] as c_char;
        i += 1;
    }
    tuid
}

/// Steinberg `FUnknown`, the COM base of every VST3 interface.
#[repr(C)]
pub struct FUnknown {
    pub vtbl: *const FUnknownVtbl,
}

#[repr(C)]
pub struct FUnknownVtbl {
    pub queryInterface: unsafe extern "system" fn(
        this: *mut FUnknown,
        _iid: *const TUID,
        obj: *mut *mut c_void,
    ) -> tresult,
    pub addRef: unsafe extern "system" fn(this: *mut FUnknown) -> u32,
    pub release: unsafe extern "system" fn(this: *mut FUnknown) -> u32,
}

/// The class name of the ARA factory class in a VST3 plug-in's
/// `IPluginFactory` (its category; create it with `IMainFactory_iid`).
pub const kARAMainFactoryClass: &core::ffi::CStr = c"ARA Main Factory Class";

/// `ARA::IMainFactory`: queried on the object created from the
/// [`kARAMainFactoryClass`] class.
#[repr(C)]
pub struct IMainFactory {
    pub vtbl: *const IMainFactoryVtbl,
}

#[repr(C)]
pub struct IMainFactoryVtbl {
    pub base: FUnknownVtbl,
    pub getFactory: unsafe extern "system" fn(this: *mut IMainFactory) -> *const ARAFactory,
}

pub const IMainFactory_iid: TUID = vst3_uid(0xDB2A1669, 0xFAFD42A5, 0xA82F864F, 0x7B6872EA);

/// `ARA::IPlugInEntryPoint`: queried on the VST3 component (`IComponent`).
#[repr(C)]
pub struct IPlugInEntryPoint {
    pub vtbl: *const IPlugInEntryPointVtbl,
}

#[repr(C)]
pub struct IPlugInEntryPointVtbl {
    pub base: FUnknownVtbl,
    pub getFactory: unsafe extern "system" fn(this: *mut IPlugInEntryPoint) -> *const ARAFactory,
    /// Deprecated as of 2.0 Draft: use
    /// `IPlugInEntryPoint2::bindToDocumentControllerWithRoles`.
    pub bindToDocumentController: unsafe extern "system" fn(
        this: *mut IPlugInEntryPoint,
        documentControllerRef: ARADocumentControllerRef,
    )
        -> *const ARAPlugInExtensionInstance,
}

pub const IPlugInEntryPoint_iid: TUID = vst3_uid(0x12814E54, 0xA1CE4076, 0x82B96813, 0x16950BD6);

/// `ARA::IPlugInEntryPoint2` (addendum 2.0 Draft): queried on the VST3
/// component. Derives from `FUnknown` directly, not from
/// `IPlugInEntryPoint`.
#[repr(C)]
pub struct IPlugInEntryPoint2 {
    pub vtbl: *const IPlugInEntryPoint2Vtbl,
}

#[repr(C)]
pub struct IPlugInEntryPoint2Vtbl {
    pub base: FUnknownVtbl,
    pub bindToDocumentControllerWithRoles:
        unsafe extern "system" fn(
            this: *mut IPlugInEntryPoint2,
            documentControllerRef: ARADocumentControllerRef,
            knownRoles: ARAPlugInInstanceRoleFlags,
            assignedRoles: ARAPlugInInstanceRoleFlags,
        ) -> *const ARAPlugInExtensionInstance,
}

pub const IPlugInEntryPoint2_iid: TUID = vst3_uid(0xCD9A5913, 0xC9EB46D7, 0x96CA53AD, 0xD1DB89F5);
