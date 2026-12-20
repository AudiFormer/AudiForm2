// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! ARA 2 hosting: a plug-in such as VocAlign or Melodyne reads a clip's
//! audio whenever it wants and plays the clip back itself, edited.
//!
//! One [`Document`] per maker's ARA factory holds the whole model the
//! plug-in sees: one musical context, a region sequence per track, an
//! audio source per clip's audio, and an audio modification and playback
//! region per clip. Every plug-in instance of that maker in the session
//! is bound to the same document, so it can see the other clips (a guide
//! for VocAlign, say). Everything here runs on the host's main thread,
//! which is ARA's model thread, except the audio readers, which the
//! plug-in may call from any thread.

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr::{null, null_mut, read_unaligned};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use af2_ara::sys::*;
use vst3::Steinberg::Vst::IComponent;
use vst3::Steinberg::{kResultOk, IPluginFactoryTrait};
use vst3::ComPtr;

use super::module::Module;

/// The newest API generation this host implements.
const HOST_GENERATION: ARAAPIGeneration = kARAAPIGeneration_2_0_Final;

/// A clip's audio as the plug-in reads it: one buffer per channel.
pub struct Samples {
    pub rate: f64,
    pub channels: Vec<Vec<f32>>,
}

impl Samples {
    pub fn frames(&self) -> usize {
        self.channels.first().map_or(0, |c| c.len())
    }
}

/// What the plug-in's window asked the host's transport to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Start,
    Stop,
    Seek(f64),
    Cycle { start: f64, duration: f64 },
    EnableCycle(bool),
}

/// The host's half, which the plug-in calls into (readers from any
/// thread). Its address is every controller's host ref.
#[derive(Default)]
pub struct HostSide {
    sources: Mutex<HashMap<u64, Arc<Samples>>>,
    /// Transport requests from the plug-in, for the app to act on.
    pub requests: Mutex<Vec<Request>>,
    /// Bumped whenever the plug-in says what a clip plays has changed.
    pub changes: AtomicU64,
    /// The last analysis progress per audio source, 0 to 1.
    pub progress: Mutex<HashMap<u64, f32>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

unsafe fn host_of<'a, T>(r: *mut T) -> Option<&'a HostSide> {
    (r as *const HostSide).as_ref()
}

fn source_id<T>(r: *mut T) -> u64 {
    r as usize as u64
}

// ---- Audio access -------------------------------------------------------

struct Reader {
    samples: Arc<Samples>,
    wide: bool,
}

unsafe extern "C" fn create_reader(
    c: ARAAudioAccessControllerHostRef,
    s: ARAAudioSourceHostRef,
    wide: ARABool,
) -> ARAAudioReaderHostRef {
    let Some(h) = host_of(c) else {
        return null_mut();
    };
    match lock(&h.sources).get(&source_id(s)) {
        Some(samples) => Box::into_raw(Box::new(Reader {
            samples: samples.clone(),
            wide: wide != 0,
        }))
        .cast(),
        None => null_mut(),
    }
}

/// Samples read by plug-ins so far (for diagnosis).
pub static READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

unsafe extern "C" fn read_samples(
    _c: ARAAudioAccessControllerHostRef,
    r: ARAAudioReaderHostRef,
    pos: ARASamplePosition,
    count: ARASampleCount,
    buffers: *const *mut c_void,
) -> ARABool {
    let Some(r) = (r as *const Reader).as_ref() else {
        return 0;
    };
    if buffers.is_null() || count < 0 {
        return 0;
    }
    let n = count as usize;
    READS.fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
    let len = r.samples.frames() as i64;
    let ok = pos >= 0 && pos + count <= len;
    for (ch, data) in r.samples.channels.iter().enumerate() {
        let b = *buffers.add(ch);
        if b.is_null() {
            continue;
        }
        if r.wide {
            let out = std::slice::from_raw_parts_mut(b as *mut f64, n);
            for (i, o) in out.iter_mut().enumerate() {
                *o = if ok { data[pos as usize + i] as f64 } else { 0.0 };
            }
        } else {
            let out = std::slice::from_raw_parts_mut(b as *mut f32, n);
            if ok {
                out.copy_from_slice(&data[pos as usize..pos as usize + n]);
            } else {
                out.fill(0.0);
            }
        }
    }
    ok as ARABool
}

unsafe extern "C" fn destroy_reader(
    _c: ARAAudioAccessControllerHostRef,
    r: ARAAudioReaderHostRef,
) {
    if !r.is_null() {
        drop(Box::from_raw(r as *mut Reader));
    }
}

static AUDIO_ACCESS: ARAAudioAccessControllerInterface = ARAAudioAccessControllerInterface {
    structSize: std::mem::size_of::<ARAAudioAccessControllerInterface>(),
    createAudioReaderForSource: Some(create_reader),
    readAudioSamples: Some(read_samples),
    destroyAudioReader: Some(destroy_reader),
};

// ---- Archiving ----------------------------------------------------------

/// An archive being read back: its bytes and the ID it was stored under.
struct ArchiveIn {
    bytes: Vec<u8>,
    id: CString,
}

unsafe extern "C" fn archive_size(
    _c: ARAArchivingControllerHostRef,
    r: ARAArchiveReaderHostRef,
) -> ARASize {
    (r as *const ArchiveIn).as_ref().map_or(0, |a| a.bytes.len())
}

unsafe extern "C" fn archive_read(
    _c: ARAArchivingControllerHostRef,
    r: ARAArchiveReaderHostRef,
    pos: ARASize,
    len: ARASize,
    buf: *mut ARAByte,
) -> ARABool {
    let Some(a) = (r as *const ArchiveIn).as_ref() else {
        return 0;
    };
    match pos.checked_add(len) {
        Some(end) if end <= a.bytes.len() && !buf.is_null() => {
            std::ptr::copy_nonoverlapping(a.bytes.as_ptr().add(pos), buf, len);
            1
        }
        _ => 0,
    }
}

unsafe extern "C" fn archive_write(
    _c: ARAArchivingControllerHostRef,
    w: ARAArchiveWriterHostRef,
    pos: ARASize,
    len: ARASize,
    buf: *const ARAByte,
) -> ARABool {
    let Some(out) = (w as *mut Vec<u8>).as_mut() else {
        return 0;
    };
    if buf.is_null() && len > 0 {
        return 0;
    }
    let Some(end) = pos.checked_add(len) else {
        return 0;
    };
    if out.len() < end {
        out.resize(end, 0);
    }
    if len > 0 {
        std::ptr::copy_nonoverlapping(buf, out.as_mut_ptr().add(pos), len);
    }
    1
}

unsafe extern "C" fn archive_progress(_c: ARAArchivingControllerHostRef, _v: f32) {}

unsafe extern "C" fn archive_id(
    _c: ARAArchivingControllerHostRef,
    r: ARAArchiveReaderHostRef,
) -> ARAPersistentID {
    (r as *const ArchiveIn).as_ref().map_or(null(), |a| a.id.as_ptr())
}

static ARCHIVING: ARAArchivingControllerInterface = ARAArchivingControllerInterface {
    structSize: std::mem::size_of::<ARAArchivingControllerInterface>(),
    getArchiveSize: Some(archive_size),
    readBytesFromArchive: Some(archive_read),
    writeBytesToArchive: Some(archive_write),
    notifyDocumentArchivingProgress: Some(archive_progress),
    notifyDocumentUnarchivingProgress: Some(archive_progress),
    getDocumentArchiveID: Some(archive_id),
};

// ---- Content access: the host offers no tempo, chords or notes yet ------

unsafe extern "C" fn no_context_content(
    _c: ARAContentAccessControllerHostRef,
    _m: ARAMusicalContextHostRef,
    _t: ARAContentType,
) -> ARABool {
    0
}

unsafe extern "C" fn context_grade(
    _c: ARAContentAccessControllerHostRef,
    _m: ARAMusicalContextHostRef,
    _t: ARAContentType,
) -> ARAContentGrade {
    kARAContentGradeInitial
}

unsafe extern "C" fn no_context_reader(
    _c: ARAContentAccessControllerHostRef,
    _m: ARAMusicalContextHostRef,
    _t: ARAContentType,
    _r: *const ARAContentTimeRange,
) -> ARAContentReaderHostRef {
    null_mut()
}

unsafe extern "C" fn no_source_content(
    _c: ARAContentAccessControllerHostRef,
    _s: ARAAudioSourceHostRef,
    _t: ARAContentType,
) -> ARABool {
    0
}

unsafe extern "C" fn source_grade(
    _c: ARAContentAccessControllerHostRef,
    _s: ARAAudioSourceHostRef,
    _t: ARAContentType,
) -> ARAContentGrade {
    kARAContentGradeInitial
}

unsafe extern "C" fn no_source_reader(
    _c: ARAContentAccessControllerHostRef,
    _s: ARAAudioSourceHostRef,
    _t: ARAContentType,
    _r: *const ARAContentTimeRange,
) -> ARAContentReaderHostRef {
    null_mut()
}

unsafe extern "C" fn no_events(
    _c: ARAContentAccessControllerHostRef,
    _r: ARAContentReaderHostRef,
) -> ARAInt32 {
    0
}

unsafe extern "C" fn no_event(
    _c: ARAContentAccessControllerHostRef,
    _r: ARAContentReaderHostRef,
    _i: ARAInt32,
) -> *const c_void {
    null()
}

unsafe extern "C" fn no_destroy_content(
    _c: ARAContentAccessControllerHostRef,
    _r: ARAContentReaderHostRef,
) {
}

static CONTENT_ACCESS: ARAContentAccessControllerInterface = ARAContentAccessControllerInterface {
    structSize: std::mem::size_of::<ARAContentAccessControllerInterface>(),
    isMusicalContextContentAvailable: Some(no_context_content),
    getMusicalContextContentGrade: Some(context_grade),
    createMusicalContextContentReader: Some(no_context_reader),
    isAudioSourceContentAvailable: Some(no_source_content),
    getAudioSourceContentGrade: Some(source_grade),
    createAudioSourceContentReader: Some(no_source_reader),
    getContentReaderEventCount: Some(no_events),
    getContentReaderDataForEvent: Some(no_event),
    destroyContentReader: Some(no_destroy_content),
};

// ---- Model updates ------------------------------------------------------

unsafe extern "C" fn analysis_progress(
    c: ARAModelUpdateControllerHostRef,
    s: ARAAudioSourceHostRef,
    state: ARAAnalysisProgressState,
    value: f32,
) {
    if let Some(h) = host_of(c) {
        let v = if state == kARAAnalysisProgressCompleted { 1.0 } else { value };
        lock(&h.progress).insert(source_id(s), v);
    }
}

unsafe extern "C" fn source_changed(
    c: ARAModelUpdateControllerHostRef,
    _s: ARAAudioSourceHostRef,
    _r: *const ARAContentTimeRange,
    _f: ARAContentUpdateFlags,
) {
    if let Some(h) = host_of(c) {
        h.changes.fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "C" fn modification_changed(
    c: ARAModelUpdateControllerHostRef,
    _m: ARAAudioModificationHostRef,
    _r: *const ARAContentTimeRange,
    _f: ARAContentUpdateFlags,
) {
    if let Some(h) = host_of(c) {
        h.changes.fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "C" fn region_changed(
    c: ARAModelUpdateControllerHostRef,
    _p: ARAPlaybackRegionHostRef,
    _r: *const ARAContentTimeRange,
    _f: ARAContentUpdateFlags,
) {
    if let Some(h) = host_of(c) {
        h.changes.fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "C" fn document_changed(c: ARAModelUpdateControllerHostRef) {
    if let Some(h) = host_of(c) {
        h.changes.fetch_add(1, Ordering::Relaxed);
    }
}

static MODEL_UPDATE: ARAModelUpdateControllerInterface = ARAModelUpdateControllerInterface {
    structSize: std::mem::size_of::<ARAModelUpdateControllerInterface>(),
    notifyAudioSourceAnalysisProgress: Some(analysis_progress),
    notifyAudioSourceContentChanged: Some(source_changed),
    notifyAudioModificationContentChanged: Some(modification_changed),
    notifyPlaybackRegionContentChanged: Some(region_changed),
    notifyDocumentDataChanged: Some(document_changed),
};

// ---- Playback requests --------------------------------------------------

unsafe fn request(c: ARAPlaybackControllerHostRef, r: Request) {
    if let Some(h) = host_of(c) {
        lock(&h.requests).push(r);
    }
}

unsafe extern "C" fn req_start(c: ARAPlaybackControllerHostRef) {
    request(c, Request::Start);
}

unsafe extern "C" fn req_stop(c: ARAPlaybackControllerHostRef) {
    request(c, Request::Stop);
}

unsafe extern "C" fn req_seek(c: ARAPlaybackControllerHostRef, t: ARATimePosition) {
    request(c, Request::Seek(t));
}

unsafe extern "C" fn req_cycle(c: ARAPlaybackControllerHostRef, start: ARATimePosition, duration: ARATimeDuration) {
    request(c, Request::Cycle { start, duration });
}

unsafe extern "C" fn req_enable_cycle(c: ARAPlaybackControllerHostRef, on: ARABool) {
    request(c, Request::EnableCycle(on != 0));
}

static PLAYBACK: ARAPlaybackControllerInterface = ARAPlaybackControllerInterface {
    structSize: std::mem::size_of::<ARAPlaybackControllerInterface>(),
    requestStartPlayback: Some(req_start),
    requestStopPlayback: Some(req_stop),
    requestSetPlaybackPosition: Some(req_seek),
    requestSetCycleRange: Some(req_cycle),
    requestEnableCycle: Some(req_enable_cycle),
};

// ---- Asserts ------------------------------------------------------------

unsafe extern "C" fn on_assert(category: ARAAssertCategory, _arg: *const c_void, diagnosis: *const c_char) {
    let text = if diagnosis.is_null() {
        String::new()
    } else {
        CStr::from_ptr(diagnosis).to_string_lossy().into_owned()
    };
    eprintln!("ARA assert ({category}): {text}");
}

static mut ASSERT: ARAAssertFunction = Some(on_assert);

// ---- The factory --------------------------------------------------------

/// A bundle's ARA factory, started for this process.
pub struct Factory {
    #[allow(dead_code)]
    ptr: *const ARAFactory,
    pub info: ARAFactory,
}

/// Factories already started in this process (ARA is started once per
/// factory and left running, as the library is never unloaded).
static STARTED: Mutex<Vec<usize>> = Mutex::new(Vec::new());

unsafe fn text(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

impl Factory {
    /// The ARA factory of `module`, if the bundle has one this host can
    /// talk to; ARA is started on it the first time.
    pub fn of(module: &Module) -> Result<Factory, String> {
        let class = module
            .classes()
            .into_iter()
            .find(|c| c.category.as_bytes() == kARAMainFactoryClass.to_bytes())
            .ok_or("It has no ARA side.")?;
        unsafe {
            let mut obj = null_mut();
            let r = module.factory.createInstance(
                class.cid.as_ptr().cast(),
                IMainFactory_iid.as_ptr().cast(),
                &mut obj,
            );
            if r != kResultOk || obj.is_null() {
                return Err("Its ARA side could not be created.".into());
            }
            let main = obj as *mut IMainFactory;
            let ptr = ((*(*main).vtbl).getFactory)(main);
            // The factory is static data in the library; the object that
            // handed it over is not needed again.
            ((*(*main).vtbl).base.release)(main as *mut FUnknown);
            if ptr.is_null() {
                return Err("Its ARA side gave no factory.".into());
            }
            let info: ARAFactory = read_unaligned(ptr);
            let size = info.structSize;
            let (lo, hi) = (info.lowestSupportedApiGeneration, info.highestSupportedApiGeneration);
            // ARM has no 2.0 draft generation: 2.0 final is the oldest there.
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            const OLDEST_GENERATION: ARAAPIGeneration = kARAAPIGeneration_2_0_Draft;
            #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
            const OLDEST_GENERATION: ARAAPIGeneration = kARAAPIGeneration_2_0_Final;
            if size < kARAFactoryMinSize || lo > HOST_GENERATION || hi < OLDEST_GENERATION {
                return Err(format!("Its ARA version ({lo} to {hi}) is not one AudiForm 2 speaks."));
            }
            let (Some(init), Some(_)) =
                (info.initializeARAWithConfiguration, info.createDocumentControllerWithDocument)
            else {
                return Err("Its ARA factory is incomplete.".into());
            };
            let mut started = lock(&STARTED);
            if !started.contains(&(ptr as usize)) {
                let config = ARAInterfaceConfiguration {
                    structSize: std::mem::size_of::<ARAInterfaceConfiguration>(),
                    desiredApiGeneration: hi.min(HOST_GENERATION),
                    assertFunctionAddress: std::ptr::addr_of_mut!(ASSERT),
                };
                init(&config);
                started.push(ptr as usize);
            }
            Ok(Factory { ptr, info })
        }
    }

    pub fn name(&self) -> String {
        unsafe { text(self.info.plugInName) }
    }

    /// The ID the plug-in stores its document archives under.
    pub fn archive_id(&self) -> String {
        unsafe { text(self.info.documentArchiveID) }
    }
}

// ---- The document -------------------------------------------------------

/// A plug-in instance bound to a document.
pub struct Bound {
    ext: ARAPlugInExtensionInstance,
}

impl Bound {
    /// Has the instance play `region` (as playback renderer) and show it
    /// (as editor renderer), for whichever of those roles it took.
    pub fn add_region(&self, doc: &Document, region: u64) {
        let Some(&(_, r)) = doc.regions.get(&region) else {
            return;
        };
        unsafe {
            let e = self.ext;
            if let Some(i) = (e.playbackRendererInterface).as_ref().map(|p| read_unaligned(p)) {
                if let Some(f) = i.addPlaybackRegion {
                    f(e.playbackRendererRef, r);
                }
            }
            if let Some(i) = (e.editorRendererInterface).as_ref().map(|p| read_unaligned(p)) {
                if let Some(f) = i.addPlaybackRegion {
                    f(e.editorRendererRef, r);
                }
            }
        }
    }

    /// Which roles the plug-in took (for diagnosis).
    pub fn describe(&self) -> String {
        let e = self.ext;
        let size = e.structSize;
        let (pr, er, ev) = (e.playbackRendererInterface, e.editorRendererInterface, e.editorViewInterface);
        format!(
            "extension size {size}, playback renderer {}, editor renderer {}, editor view {}",
            !pr.is_null(),
            !er.is_null(),
            !ev.is_null()
        )
    }

    /// Tells the instance's editor view which clips are selected.
    pub fn select(&self, doc: &Document, clips: &[u64]) {
        let refs: Vec<ARAPlaybackRegionRef> =
            clips.iter().filter_map(|c| doc.regions.get(c).map(|&(_, r)| r)).collect();
        // As DAWs do: the clips' tracks and the time they span too.
        let mut seqs: Vec<ARARegionSequenceRef> = Vec::new();
        let (mut lo, mut hi) = (f64::MAX, f64::MIN);
        for c in clips {
            if let Some(&(t, start, dur)) = doc.spans.get(c) {
                if let Some(&s) = doc.sequences.get(&t) {
                    if !seqs.contains(&s) {
                        seqs.push(s);
                    }
                }
                lo = lo.min(start);
                hi = hi.max(start + dur);
            }
        }
        let range = ARAContentTimeRange {
            start: lo,
            duration: hi - lo,
        };
        let sel = ARAViewSelection {
            structSize: std::mem::size_of::<ARAViewSelection>(),
            playbackRegionRefsCount: refs.len(),
            playbackRegionRefs: refs.as_ptr(),
            regionSequenceRefsCount: seqs.len(),
            regionSequenceRefs: seqs.as_ptr(),
            timeRange: if hi > lo { &range } else { null() },
        };
        unsafe {
            let e = self.ext;
            if let Some(i) = (e.editorViewInterface).as_ref().map(|p| read_unaligned(p)) {
                if let Some(f) = i.notifySelection {
                    f(e.editorViewRef, &sel);
                }
            }
        }
    }

    /// Takes `region` off this instance, before it is destroyed.
    pub fn remove_region(&self, doc: &Document, region: u64) {
        let Some(&(_, r)) = doc.regions.get(&region) else {
            return;
        };
        unsafe {
            let e = self.ext;
            if let Some(i) = (e.playbackRendererInterface).as_ref().map(|p| read_unaligned(p)) {
                if let Some(f) = i.removePlaybackRegion {
                    f(e.playbackRendererRef, r);
                }
            }
            if let Some(i) = (e.editorRendererInterface).as_ref().map(|p| read_unaligned(p)) {
                if let Some(f) = i.removePlaybackRegion {
                    f(e.editorRendererRef, r);
                }
            }
        }
    }
}

static CLIP_COLOR: ARAColor = ARAColor { r: 0.35, g: 0.6, b: 0.9 };

/// One maker's ARA document: everything its plug-ins can see.
pub struct Document {
    pub host: Arc<HostSide>,
    _host_instance: Box<ARADocumentControllerHostInstance>,
    ctl: ARADocumentControllerRef,
    dc: ARADocumentControllerInterface,
    pub factory: Factory,
    context: ARAMusicalContextRef,
    sequences: HashMap<u64, ARARegionSequenceRef>,
    sources: HashMap<u64, ARAAudioSourceRef>,
    /// Per clip: its audio modification and playback region.
    regions: HashMap<u64, (ARAAudioModificationRef, ARAPlaybackRegionRef)>,
    /// Per clip: its track, and where it plays (start, duration).
    spans: HashMap<u64, (u64, f64, f64)>,
    editing: u32,
    /// The archive being restored from, until the restore ends.
    restoring: Option<Box<ArchiveIn>>,
}

/// Calls a document controller function, when the plug-in has it.
macro_rules! dc {
    ($d:expr, $f:ident $(, $a:expr)*) => {{
        let f = $d.dc.$f;
        f.map(|f| f($d.ctl $(, $a)*))
    }};
}

impl Document {
    /// Starts a document for `factory`.
    pub fn new(factory: Factory, name: &str) -> Result<Document, String> {
        let host = Arc::new(HostSide::default());
        let h = Arc::as_ptr(&host) as *mut c_void;
        let host_instance = Box::new(ARADocumentControllerHostInstance {
            structSize: std::mem::size_of::<ARADocumentControllerHostInstance>(),
            audioAccessControllerHostRef: h.cast(),
            audioAccessControllerInterface: &AUDIO_ACCESS,
            archivingControllerHostRef: h.cast(),
            archivingControllerInterface: &ARCHIVING,
            contentAccessControllerHostRef: h.cast(),
            contentAccessControllerInterface: &CONTENT_ACCESS,
            modelUpdateControllerHostRef: h.cast(),
            modelUpdateControllerInterface: &MODEL_UPDATE,
            playbackControllerHostRef: h.cast(),
            playbackControllerInterface: &PLAYBACK,
        });
        let name = CString::new(name).unwrap_or_default();
        let props = ARADocumentProperties {
            structSize: std::mem::size_of::<ARADocumentProperties>(),
            name: name.as_ptr(),
        };
        unsafe {
            let make = factory
                .info
                .createDocumentControllerWithDocument
                .ok_or("Its ARA factory is incomplete.")?;
            let inst = make(&*host_instance, &props);
            if inst.is_null() {
                return Err("It would not start an ARA document.".into());
            }
            let inst: ARADocumentControllerInstance = read_unaligned(inst);
            let ifc = inst.documentControllerInterface;
            if ifc.is_null() {
                return Err("Its ARA document has no controls.".into());
            }
            let mut doc = Document {
                host,
                _host_instance: host_instance,
                ctl: inst.documentControllerRef,
                dc: read_unaligned(ifc),
                factory,
                context: null_mut(),
                sequences: HashMap::new(),
                sources: HashMap::new(),
                regions: HashMap::new(),
                spans: HashMap::new(),
                editing: 0,
                restoring: None,
            };
            doc.edit(|d| {
                let props = ARAMusicalContextProperties {
                    structSize: std::mem::size_of::<ARAMusicalContextProperties>(),
                    name: c"Session".as_ptr(),
                    orderIndex: 0,
                    color: &CLIP_COLOR,
                };
                d.context = dc!(d, createMusicalContext, 1 as ARAMusicalContextHostRef, &props)
                    .unwrap_or(null_mut());
            });
            Ok(doc)
        }
    }

    /// Runs `f` inside one edit: the plug-in sees all its changes at once.
    pub fn edit<R>(&mut self, f: impl FnOnce(&mut Document) -> R) -> R {
        if self.editing == 0 {
            unsafe {
                dc!(self, beginEditing);
            }
        }
        self.editing += 1;
        let r = f(self);
        self.editing -= 1;
        if self.editing == 0 {
            unsafe {
                dc!(self, endEditing);
                dc!(self, notifyModelUpdates);
            }
        }
        r
    }

    /// Lets the plug-in report changes and progress; call it now and then
    /// from the main thread (ARA asks for this in idle time).
    pub fn idle(&mut self) {
        if self.editing == 0 {
            unsafe {
                dc!(self, notifyModelUpdates);
            }
        }
    }

    /// Adds (or renames) the region sequence for track `id`.
    pub fn track(&mut self, id: u64, name: &str, order: i32) {
        let name = CString::new(name).unwrap_or_default();
        let props = ARARegionSequenceProperties {
            structSize: std::mem::size_of::<ARARegionSequenceProperties>(),
            name: name.as_ptr(),
            orderIndex: order,
            musicalContextRef: self.context,
            color: &CLIP_COLOR,
        };
        self.edit(|d| unsafe {
            if let Some(&s) = d.sequences.get(&id) {
                dc!(d, updateRegionSequenceProperties, s, &props);
            } else if let Some(s) = dc!(d, createRegionSequence, id as usize as ARARegionSequenceHostRef, &props) {
                if !s.is_null() {
                    d.sequences.insert(id, s);
                }
            }
        });
    }

    /// Adds audio source `id`: audio the plug-in may read and analyse.
    /// `id` must be above 0 and stay the same for the same audio across
    /// saves (it is part of the source's persistent ID).
    pub fn source(&mut self, id: u64, name: &str, samples: Arc<Samples>) {
        let frames = samples.frames() as i64;
        let props_name = CString::new(name).unwrap_or_default();
        let pid = CString::new(format!("af2-source-{id}")).unwrap_or_default();
        // A VST3 speaker arrangement: mono, or stereo (left and right).
        let arrangement: u64 = if samples.channels.len() == 1 { 1 << 19 } else { 3 };
        let props = ARAAudioSourceProperties {
            structSize: std::mem::size_of::<ARAAudioSourceProperties>(),
            name: props_name.as_ptr(),
            persistentID: pid.as_ptr(),
            sampleCount: frames,
            sampleRate: samples.rate,
            channelCount: samples.channels.len() as ARAChannelCount,
            merits64BitSamples: 0,
            channelArrangementDataType: kARAChannelArrangementVST3SpeakerArrangement,
            channelArrangement: (&arrangement as *const u64).cast(),
        };
        lock(&self.host.sources).insert(id, samples);
        // Access is enabled within the same edit, so plug-ins that start
        // analysing when an edit ends (Auto-Tune Pro) find it readable.
        self.edit(|d| unsafe {
            if d.sources.contains_key(&id) {
                return;
            }
            if let Some(s) = dc!(d, createAudioSource, id as usize as ARAAudioSourceHostRef, &props)
                .filter(|s| !s.is_null())
            {
                d.sources.insert(id, s);
                dc!(d, enableAudioSourceSamplesAccess, s, 1);
            }
        });
    }

    /// Places clip `id`, playing `duration` seconds of source `source`
    /// from `start_in_source` at `start` on track `track`'s sequence.
    pub fn clip(&mut self, id: u64, source: u64, track: u64, start_in_source: f64, duration: f64, start: f64) {
        let Some(&src) = self.sources.get(&source) else {
            return;
        };
        let seq = self.sequences.get(&track).copied().unwrap_or(null_mut());
        // Named and coloured: ARA allows neither, but some plug-ins
        // (Auto-Tune Pro) read both when storing the document.
        let clip_name = CString::new(format!("Clip {id}")).unwrap_or_default();
        let props = ARAPlaybackRegionProperties {
            structSize: std::mem::size_of::<ARAPlaybackRegionProperties>(),
            transformationFlags: kARAPlaybackTransformationNoChanges,
            startInModificationTime: start_in_source,
            durationInModificationTime: duration,
            startInPlaybackTime: start,
            durationInPlaybackTime: duration,
            musicalContextRef: self.context,
            regionSequenceRef: seq,
            name: clip_name.as_ptr(),
            color: &CLIP_COLOR,
        };
        self.spans.insert(id, (track, start, duration));
        self.edit(|d| unsafe {
            if let Some(&(_, r)) = d.regions.get(&id) {
                dc!(d, updatePlaybackRegionProperties, r, &props);
                return;
            }
            let pid = CString::new(format!("af2-clip-{id}")).unwrap_or_default();
            let mprops = ARAAudioModificationProperties {
                structSize: std::mem::size_of::<ARAAudioModificationProperties>(),
                name: clip_name.as_ptr(),
                persistentID: pid.as_ptr(),
            };
            let Some(m) = dc!(d, createAudioModification, src, id as usize as ARAAudioModificationHostRef, &mprops)
                .filter(|m| !m.is_null())
            else {
                return;
            };
            match dc!(d, createPlaybackRegion, m, id as usize as ARAPlaybackRegionHostRef, &props)
                .filter(|r| !r.is_null())
            {
                Some(r) => {
                    d.regions.insert(id, (m, r));
                }
                None => {
                    dc!(d, destroyAudioModification, m);
                }
            }
        });
    }

    /// Asks the plug-in to analyze source `id` for everything it can
    /// (Auto-Tune's pitch tracking, Melodyne's notes), as hosts do when a
    /// source comes in.
    pub fn analyze(&mut self, id: u64) {
        let Some(&src) = self.sources.get(&id) else {
            return;
        };
        let (n, types) = (self.factory.info.analyzeableContentTypesCount, self.factory.info.analyzeableContentTypes);
        unsafe {
            if n == 0 || types.is_null() {
                let notes = [kARAContentTypeNotes];
                dc!(self, requestAudioSourceContentAnalysis, src, 1, notes.as_ptr());
            } else {
                dc!(self, requestAudioSourceContentAnalysis, src, n, types);
            }
        }
    }

    /// Whether clip `id` is in the document.
    pub fn has_clip(&self, id: u64) -> bool {
        self.regions.contains_key(&id)
    }

    /// Removes clip `id` (take it off every bound instance first).
    pub fn remove_clip(&mut self, id: u64) {
        self.spans.remove(&id);
        let Some((m, r)) = self.regions.remove(&id) else {
            return;
        };
        self.edit(|d| unsafe {
            dc!(d, destroyPlaybackRegion, r);
            dc!(d, destroyAudioModification, m);
        });
    }

    /// Removes audio source `id` (after its clips).
    pub fn remove_source(&mut self, id: u64) {
        let Some(s) = self.sources.remove(&id) else {
            return;
        };
        unsafe {
            dc!(self, enableAudioSourceSamplesAccess, s, 0);
        }
        self.edit(|d| unsafe {
            dc!(d, destroyAudioSource, s);
        });
        lock(&self.host.sources).remove(&id);
    }

    /// The plug-in's archive of the whole document, to save with the
    /// session.
    pub fn store(&mut self) -> Option<Vec<u8>> {
        let mut out: Vec<u8> = Vec::new();
        let ok = unsafe { dc!(self, storeDocumentToArchive, (&mut out as *mut Vec<u8>).cast()) };
        (ok == Some(1)).then_some(out)
    }

    /// Starts rebuilding the document stored in `bytes`: the tracks,
    /// sources and clips described until [`Document::end_restore`] take
    /// back what the plug-in kept for them (by their persistent IDs).
    pub fn begin_restore(&mut self, bytes: Vec<u8>) -> bool {
        if self.restoring.is_some() {
            return false;
        }
        let a = Box::new(ArchiveIn {
            bytes,
            id: CString::new(self.factory.archive_id()).unwrap_or_default(),
        });
        if self.editing == 0 {
            unsafe {
                dc!(self, beginEditing);
            }
        }
        self.editing += 1;
        let r = &*a as *const ArchiveIn as *mut c_void;
        let ok = unsafe { dc!(self, beginRestoringDocumentFromArchive, r.cast()) } == Some(1);
        self.restoring = Some(a);
        ok
    }

    /// Ends a restore begun with [`Document::begin_restore`].
    pub fn end_restore(&mut self) -> bool {
        let Some(a) = self.restoring.take() else {
            return false;
        };
        let r = &*a as *const ArchiveIn as *mut c_void;
        let ok = unsafe { dc!(self, endRestoringDocumentFromArchive, r.cast()) } == Some(1);
        self.editing = self.editing.saturating_sub(1);
        if self.editing == 0 {
            unsafe {
                dc!(self, endEditing);
                dc!(self, notifyModelUpdates);
            }
        }
        drop(a);
        ok
    }

    /// Binds a freshly started plug-in instance to this document. Call it
    /// after `initialize` and before its state, activation or window.
    pub fn bind(&self, component: &ComPtr<IComponent>) -> Option<Bound> {
        let roles = kARAPlaybackRendererRole | kARAEditorRendererRole | kARAEditorViewRole;
        unsafe {
            let u = component.as_ptr() as *mut FUnknown;
            let mut ep = null_mut();
            let r = ((*(*u).vtbl).queryInterface)(u, IPlugInEntryPoint2_iid.as_ptr().cast(), &mut ep);
            if r != kResultOk || ep.is_null() {
                return None;
            }
            let ep = ep as *mut IPlugInEntryPoint2;
            let ext = ((*(*ep).vtbl).bindToDocumentControllerWithRoles)(ep, self.ctl, roles, roles);
            ((*(*ep).vtbl).base.release)(ep as *mut FUnknown);
            if ext.is_null() {
                return None;
            }
            Some(Bound { ext: read_unaligned(ext) })
        }
    }
}

impl Drop for Document {
    fn drop(&mut self) {
        let regions: Vec<u64> = self.regions.keys().copied().collect();
        let sources: Vec<u64> = self.sources.keys().copied().collect();
        for id in regions {
            self.remove_clip(id);
        }
        for id in sources {
            self.remove_source(id);
        }
        self.edit(|d| unsafe {
            for (_, s) in d.sequences.drain() {
                dc!(d, destroyRegionSequence, s);
            }
            if !d.context.is_null() {
                dc!(d, destroyMusicalContext, d.context);
            }
        });
        unsafe {
            dc!(self, destroyDocumentController);
        }
    }
}
