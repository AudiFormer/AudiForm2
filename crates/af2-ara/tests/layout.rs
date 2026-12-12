// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Layout checks for the ARA bindings against the C headers, worked out by
//! hand for x86-64 Windows (LLP64: pointers and size_t 8 bytes, long 4).
//!
//! `ARAInterface.h` sets `#pragma pack(push, 1)` on x86/x86-64, so there is
//! no padding anywhere: every offset is the plain sum of the sizes before
//! it (ARASize/pointers/refs/fn pointers/double/int64 = 8, ARAInt32/ARABool/
//! enums/float = 4, ARAByte = 1) and every struct has alignment 1.

#![cfg(target_arch = "x86_64")]

use af2_ara::sys::*;
use core::mem::{align_of, offset_of, size_of};

/// `size_of::<$t>() == $size` and each `(field, offset)`.
macro_rules! layout {
    ($t:ty, $size:expr, [$(($f:ident, $off:expr)),* $(,)?]) => {{
        assert_eq!(size_of::<$t>(), $size, concat!("size of ", stringify!($t)));
        assert_eq!(align_of::<$t>(), 1, concat!("pack(1) alignment of ", stringify!($t)));
        $(assert_eq!(offset_of!($t, $f), $off, concat!(stringify!($t), "::", stringify!($f)));)*
    }};
}

/// A function-pointer table: `structSize` + `n` pointers, nothing else.
macro_rules! table {
    ($t:ty, $n:expr, $first:ident, $last:ident) => {{
        layout!(
            $t,
            8 + 8 * $n,
            [(structSize, 0), ($first, 8), ($last, 8 + 8 * ($n - 1))]
        );
    }};
}

#[test]
fn model_graph_properties() {
    // r g b: 3 floats.
    layout!(ARAColor, 12, [(r, 0), (g, 4), (b, 8)]);
    // structSize 8, name 8.
    layout!(ARADocumentProperties, 16, [(structSize, 0), (name, 8)]);
    // structSize 8, name 8, orderIndex 4, color 8.
    layout!(
        ARAMusicalContextProperties,
        28,
        [(structSize, 0), (name, 8), (orderIndex, 16), (color, 20)]
    );
    // structSize 8, name 8, orderIndex 4, musicalContextRef 8, color 8.
    layout!(
        ARARegionSequenceProperties,
        36,
        [
            (structSize, 0),
            (name, 8),
            (orderIndex, 16),
            (musicalContextRef, 20),
            (color, 28)
        ]
    );
    // structSize, name, persistentID, sampleCount, sampleRate: 5 x 8 = 40;
    // channelCount 4, merits64BitSamples 4, channelArrangementDataType 4,
    // channelArrangement 8.
    layout!(
        ARAAudioSourceProperties,
        60,
        [
            (structSize, 0),
            (name, 8),
            (persistentID, 16),
            (sampleCount, 24),
            (sampleRate, 32),
            (channelCount, 40),
            (merits64BitSamples, 44),
            (channelArrangementDataType, 48),
            (channelArrangement, 52),
        ]
    );
    layout!(
        ARAAudioModificationProperties,
        24,
        [(structSize, 0), (name, 8), (persistentID, 16)]
    );
    // structSize 8, transformationFlags 4, four doubles (12..44),
    // musicalContextRef, regionSequenceRef, name, color: 4 x 8.
    layout!(
        ARAPlaybackRegionProperties,
        76,
        [
            (structSize, 0),
            (transformationFlags, 8),
            (startInModificationTime, 12),
            (durationInModificationTime, 20),
            (startInPlaybackTime, 28),
            (durationInPlaybackTime, 36),
            (musicalContextRef, 44),
            (regionSequenceRef, 52),
            (name, 60),
            (color, 68),
        ]
    );
}

#[test]
fn content_events() {
    layout!(ARAContentTimeRange, 16, [(start, 0), (duration, 8)]);
    layout!(
        ARAContentTempoEntry,
        16,
        [(timePosition, 0), (quarterPosition, 8)]
    );
    layout!(
        ARAContentBarSignature,
        16,
        [(numerator, 0), (denominator, 4), (position, 8)]
    );
    // 3 x 4-byte (frequency, pitchNumber, volume) then 4 doubles.
    layout!(
        ARAContentNote,
        44,
        [
            (frequency, 0),
            (pitchNumber, 4),
            (volume, 8),
            (startPosition, 12),
            (attackDuration, 20),
            (noteDuration, 28),
            (signalDuration, 36),
        ]
    );
    // 4 + 4 + float[12] (48) + name 8.
    layout!(
        ARAContentTuning,
        64,
        [
            (concertPitchFrequency, 0),
            (root, 4),
            (tunings, 8),
            (name, 56)
        ]
    );
    // root 4, intervals byte[12], name 8, position 8.
    layout!(
        ARAContentKeySignature,
        32,
        [(root, 0), (intervals, 4), (name, 16), (position, 24)]
    );
    // root 4, bass 4, intervals byte[12], name 8, position 8.
    layout!(
        ARAContentChord,
        36,
        [
            (root, 0),
            (bass, 4),
            (intervals, 8),
            (name, 20),
            (position, 28)
        ]
    );
}

#[test]
fn host_controller_interfaces() {
    table!(
        ARAAudioAccessControllerInterface,
        3,
        createAudioReaderForSource,
        destroyAudioReader
    );
    table!(
        ARAArchivingControllerInterface,
        6,
        getArchiveSize,
        getDocumentArchiveID
    );
    table!(
        ARAContentAccessControllerInterface,
        9,
        isMusicalContextContentAvailable,
        destroyContentReader
    );
    table!(
        ARAModelUpdateControllerInterface,
        5,
        notifyAudioSourceAnalysisProgress,
        notifyDocumentDataChanged
    );
    table!(
        ARAPlaybackControllerInterface,
        5,
        requestStartPlayback,
        requestEnableCycle
    );
    assert_eq!(
        offset_of!(
            ARAContentAccessControllerInterface,
            getContentReaderEventCount
        ),
        8 + 6 * 8
    );
    assert_eq!(
        offset_of!(ARAPlaybackControllerInterface, requestSetCycleRange),
        8 + 3 * 8
    );
    // structSize + 5 (ref, interface) pairs.
    layout!(
        ARADocumentControllerHostInstance,
        8 + 10 * 8,
        [
            (structSize, 0),
            (audioAccessControllerHostRef, 8),
            (audioAccessControllerInterface, 16),
            (archivingControllerHostRef, 24),
            (contentAccessControllerInterface, 48),
            (modelUpdateControllerHostRef, 56),
            (playbackControllerInterface, 80),
        ]
    );
}

#[test]
fn filters_and_algorithms() {
    // structSize 8, documentData 4, then count/ptr/ptr/count/ptr/ptr x 8.
    layout!(
        ARARestoreObjectsFilter,
        60,
        [
            (structSize, 0),
            (documentData, 8),
            (audioSourceIDsCount, 12),
            (audioSourceArchiveIDs, 20),
            (audioSourceCurrentIDs, 28),
            (audioModificationIDsCount, 36),
            (audioModificationArchiveIDs, 44),
            (audioModificationCurrentIDs, 52),
        ]
    );
    layout!(
        ARAStoreObjectsFilter,
        44,
        [
            (structSize, 0),
            (documentData, 8),
            (audioSourceRefsCount, 12),
            (audioSourceRefs, 20),
            (audioModificationRefsCount, 28),
            (audioModificationRefs, 36),
        ]
    );
    layout!(
        ARAProcessingAlgorithmProperties,
        24,
        [(structSize, 0), (persistentID, 8), (name, 16)]
    );
}

#[test]
fn document_controller_interface() {
    // 54 function pointers (counted in the header once by hand and once with
    // `grep -c "ARA_CALL \*"` over the struct body).
    table!(
        ARADocumentControllerInterface,
        54,
        destroyDocumentController,
        isAudioModificationPreservingAudioSourceSignal
    );
    // Entry n (1-based) sits at 8 + 8 * (n - 1).
    let at = |n: usize| 8 + 8 * (n - 1);
    assert_eq!(
        offset_of!(ARADocumentControllerInterface, notifyModelUpdates),
        at(5)
    );
    assert_eq!(
        offset_of!(ARADocumentControllerInterface, storeDocumentToArchive),
        at(8)
    );
    assert_eq!(
        offset_of!(ARADocumentControllerInterface, createAudioSource),
        at(14)
    );
    assert_eq!(
        offset_of!(ARADocumentControllerInterface, destroyAudioModification),
        at(24)
    );
    assert_eq!(
        offset_of!(ARADocumentControllerInterface, createPlaybackRegion),
        at(25)
    );
    assert_eq!(
        offset_of!(
            ARADocumentControllerInterface,
            requestAudioSourceContentAnalysis
        ),
        at(30)
    );
    assert_eq!(
        offset_of!(ARADocumentControllerInterface, destroyContentReader),
        at(41)
    );
    assert_eq!(
        offset_of!(ARADocumentControllerInterface, createRegionSequence),
        at(42)
    );
    assert_eq!(
        offset_of!(
            ARADocumentControllerInterface,
            getPlaybackRegionHeadAndTailTime
        ),
        at(45)
    );
    assert_eq!(
        offset_of!(ARADocumentControllerInterface, restoreObjectsFromArchive),
        at(46)
    );
    assert_eq!(
        offset_of!(ARADocumentControllerInterface, isLicensedForCapabilities),
        at(52)
    );

    layout!(
        ARADocumentControllerInstance,
        24,
        [
            (structSize, 0),
            (documentControllerRef, 8),
            (documentControllerInterface, 16)
        ]
    );
}

#[test]
fn factory_and_configuration() {
    // structSize 8, desiredApiGeneration 4, assertFunctionAddress 8.
    layout!(
        ARAInterfaceConfiguration,
        20,
        [
            (structSize, 0),
            (desiredApiGeneration, 8),
            (assertFunctionAddress, 12)
        ]
    );
    // structSize 8, two generations 4+4, then 13 eight-byte members
    // (factoryID .. analyzeableContentTypes) 16..120, then two int32.
    layout!(
        ARAFactory,
        128,
        [
            (structSize, 0),
            (lowestSupportedApiGeneration, 8),
            (highestSupportedApiGeneration, 12),
            (factoryID, 16),
            (initializeARAWithConfiguration, 24),
            (uninitializeARA, 32),
            (plugInName, 40),
            (version, 64),
            (createDocumentControllerWithDocument, 72),
            (documentArchiveID, 80),
            (compatibleDocumentArchiveIDsCount, 88),
            (compatibleDocumentArchiveIDs, 96),
            (analyzeableContentTypesCount, 104),
            (analyzeableContentTypes, 112),
            (supportedPlaybackTransformationFlags, 120),
            (supportsStoringAudioFileChunks, 124),
        ]
    );
}

#[test]
fn plug_in_instance_interfaces() {
    table!(
        ARAPlaybackRendererInterface,
        2,
        addPlaybackRegion,
        removePlaybackRegion
    );
    table!(
        ARAEditorRendererInterface,
        4,
        addPlaybackRegion,
        removeRegionSequence
    );
    table!(
        ARAEditorViewInterface,
        2,
        notifySelection,
        notifyHideRegionSequences
    );
    table!(
        ARAPlugInExtensionInterface,
        2,
        setPlaybackRegion,
        removePlaybackRegion
    );
    layout!(
        ARAViewSelection,
        48,
        [
            (structSize, 0),
            (playbackRegionRefsCount, 8),
            (playbackRegionRefs, 16),
            (regionSequenceRefsCount, 24),
            (regionSequenceRefs, 32),
            (timeRange, 40),
        ]
    );
    // structSize + 4 (ref, interface) pairs.
    layout!(
        ARAPlugInExtensionInstance,
        72,
        [
            (structSize, 0),
            (plugInExtensionRef, 8),
            (plugInExtensionInterface, 16),
            (playbackRendererRef, 24),
            (editorRendererInterface, 48),
            (editorViewInterface, 64),
        ]
    );
}

#[test]
fn min_sizes_match_header_macros() {
    // ARA_IMPLEMENTED_STRUCT_SIZE(T, m) = offsetof(T, m) + sizeof(m).
    assert_eq!(kARADocumentPropertiesMinSize, 16);
    assert_eq!(kARAMusicalContextPropertiesMinSize, 8);
    assert_eq!(kARARegionSequencePropertiesMinSize, 28);
    assert_eq!(kARAAudioSourcePropertiesMinSize, 48);
    assert_eq!(kARAAudioModificationPropertiesMinSize, 24);
    assert_eq!(kARAPlaybackRegionPropertiesMinSize, 52);
    assert_eq!(kARAAudioAccessControllerInterfaceMinSize, 32);
    assert_eq!(kARAArchivingControllerInterfaceMinSize, 48);
    assert_eq!(kARAContentAccessControllerInterfaceMinSize, 80);
    assert_eq!(kARAModelUpdateControllerInterfaceMinSize, 32);
    assert_eq!(kARAPlaybackControllerInterfaceMinSize, 48);
    assert_eq!(kARADocumentControllerHostInstanceMinSize, 88);
    assert_eq!(kARARestoreObjectsFilterMinSize, 60);
    assert_eq!(kARAStoreObjectsFilterMinSize, 44);
    assert_eq!(kARAProcessingAlgorithmPropertiesMinSize, 24);
    assert_eq!(kARADocumentControllerInterfaceMinSize, 8 + 41 * 8);
    assert_eq!(kARADocumentControllerInstanceMinSize, 24);
    assert_eq!(kARAInterfaceConfigurationMinSize, 20);
    assert_eq!(kARAFactoryMinSize, 124);
    assert_eq!(kARAPlaybackRendererInterfaceMinSize, 24);
    assert_eq!(kARAEditorRendererInterfaceMinSize, 40);
    assert_eq!(kARAViewSelectionMinSize, 48);
    assert_eq!(kARAEditorViewInterfaceMinSize, 24);
    assert_eq!(kARAPlugInExtensionInterfaceMinSize, 24);
    assert_eq!(kARAPlugInExtensionInstanceMinSize, 24);
}

#[test]
fn implements_field() {
    let mut props: ARAAudioSourceProperties = unsafe { core::mem::zeroed() };
    props.structSize = kARAAudioSourcePropertiesMinSize;
    let p = &props as *const ARAAudioSourceProperties;
    unsafe {
        assert!(af2_ara::ara_implements_field!(
            p,
            ARAAudioSourceProperties,
            merits64BitSamples
        ));
        assert!(!af2_ara::ara_implements_field!(
            p,
            ARAAudioSourceProperties,
            channelArrangementDataType
        ));
    }
    assert_eq!(
        af2_ara::ara_implemented_struct_size!(ARAAudioSourceProperties, channelArrangement),
        size_of::<ARAAudioSourceProperties>()
    );
}

#[test]
fn enum_values() {
    assert_eq!(size_of::<ARAAPIGeneration>(), 4);
    assert_eq!(kARAAPIGeneration_2_0_Final, 4);
    assert_eq!(kARAAPIGeneration_2_3_Final, 6);
    assert_eq!(kARAPlaybackTransformationContentBasedFades, 0b1100);
    assert_eq!(kARAContentTypeSheetChords, 45);
    assert_eq!(
        kARAPlaybackRendererRole | kARAEditorRendererRole | kARAEditorViewRole,
        7
    );
    assert_eq!(kARAInvalidPitchNumber, i32::MIN);
}

#[test]
fn vst3_interfaces() {
    // COM vtables: FUnknown's 3 methods, then the interface's own.
    assert_eq!(
        size_of::<FUnknownVtbl>(),
        size_of::<vst3::Steinberg::FUnknownVtbl>()
    );
    assert_eq!(size_of::<IMainFactoryVtbl>(), 4 * 8);
    assert_eq!(size_of::<IPlugInEntryPointVtbl>(), 5 * 8);
    assert_eq!(size_of::<IPlugInEntryPoint2Vtbl>(), 4 * 8);
    assert_eq!(offset_of!(IMainFactoryVtbl, getFactory), 24);
    assert_eq!(
        offset_of!(IPlugInEntryPointVtbl, bindToDocumentController),
        32
    );
    assert_eq!(
        offset_of!(IPlugInEntryPoint2Vtbl, bindToDocumentControllerWithRoles),
        24
    );
    assert_eq!(kARAMainFactoryClass.to_bytes(), b"ARA Main Factory Class");
}

#[test]
fn iids_match_vst3_crate_layout() {
    use vst3::Steinberg as sb;
    // Same packing function as the vst3 crate for IIDs it declares.
    assert_eq!(
        vst3_uid(0x00000000, 0x00000000, 0xC0000000, 0x00000046),
        sb::FUnknown_iid
    );
    assert_eq!(
        vst3_uid(0x7A4D811C, 0x52114A1F, 0xAED9D2EE, 0x0B43BF9F),
        sb::IPluginFactory_iid
    );
    assert_eq!(
        vst3_uid(0xDB2A1669, 0xFAFD42A5, 0xA82F864F, 0x7B6872EA),
        vst3::uid(0xDB2A1669, 0xFAFD42A5, 0xA82F864F, 0x7B6872EA)
    );
    assert_eq!(
        IPlugInEntryPoint_iid,
        vst3::uid(0x12814E54, 0xA1CE4076, 0x82B96813, 0x16950BD6)
    );
    assert_eq!(
        IPlugInEntryPoint2_iid,
        vst3::uid(0xCD9A5913, 0xC9EB46D7, 0x96CA53AD, 0xD1DB89F5)
    );
}

#[cfg(windows)]
#[test]
fn main_factory_iid_bytes_windows() {
    // GUID {DB2A1669-FAFD-42A5-A82F-864F7B6872EA} in COM memory order.
    let expected: [u8; 16] = [
        0x69, 0x16, 0x2A, 0xDB, 0xFD, 0xFA, 0xA5, 0x42, 0xA8, 0x2F, 0x86, 0x4F, 0x7B, 0x68, 0x72,
        0xEA,
    ];
    assert_eq!(IMainFactory_iid.map(|c| c as u8), expected);
}
