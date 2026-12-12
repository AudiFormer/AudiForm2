// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Reads the ARA factory of a real installed plug-in (ignored by default):
//! `AF2_ARA_VST3="C:\...\VocAlign6Pro.vst3" cargo test -p af2-vst3 --test ara_probe -- --ignored --nocapture`
//! It finds the bundle's ARA main factory class, asks it for the ARA
//! factory, prints what the factory says and checks that the plug-in's
//! audio class offers the ARA entry point. ARA itself is not started.

use std::ffi::{c_char, c_void, CStr};
use std::path::PathBuf;

use af2_ara::sys::{
    ARAFactory, IMainFactory, IMainFactory_iid, IPlugInEntryPoint2_iid, IPlugInEntryPoint_iid,
    FUnknown,
};
use af2_vst3::host::module::Module;
use vst3::Steinberg::{kResultOk, IPluginFactoryTrait};

unsafe fn text(p: *const c_char) -> String {
    if p.is_null() {
        "(none)".into()
    } else {
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

unsafe fn release(obj: *mut c_void) {
    let u = obj as *mut FUnknown;
    ((*(*u).vtbl).release)(u);
}

#[test]
#[ignore]
fn a_real_ara_plugin_gives_its_factory() {
    let Some(b) = std::env::var_os("AF2_ARA_VST3") else {
        return;
    };
    af2_vst3::host::init_com();
    let module = Module::open(&PathBuf::from(b)).expect("opens");
    let classes = module.classes();
    for c in &classes {
        println!("class {:?} [{}] {}", c.name, c.category, c.hex());
    }
    let ara = classes
        .iter()
        .find(|c| c.category == "ARA Main Factory Class")
        .expect("an ARA main factory class");
    unsafe {
        let mut obj = std::ptr::null_mut();
        let r = module.factory.createInstance(
            ara.cid.as_ptr().cast(),
            IMainFactory_iid.as_ptr().cast(),
            &mut obj,
        );
        assert!(r == kResultOk && !obj.is_null(), "IMainFactory: {r}");
        let mf = obj as *mut IMainFactory;
        let f = ((*(*mf).vtbl).getFactory)(mf);
        assert!(!f.is_null(), "no ARA factory");
        let f: ARAFactory = std::ptr::read_unaligned(f);
        let size = f.structSize;
        println!("ARA factory: {} bytes (ours {})", size, std::mem::size_of::<ARAFactory>());
        println!("  plug-in   {}", text(f.plugInName));
        println!("  maker     {}", text(f.manufacturerName));
        println!("  version   {}", text(f.version));
        println!("  id        {}", text(f.factoryID));
        println!("  archive   {}", text(f.documentArchiveID));
        let (lo, hi) = (f.lowestSupportedApiGeneration, f.highestSupportedApiGeneration);
        println!("  API generations {lo}..={hi}");
        let n = f.analyzeableContentTypesCount;
        let types: Vec<i32> = (0..n)
            .map(|i| std::ptr::read_unaligned(f.analyzeableContentTypes.add(i)))
            .collect();
        println!("  analyses  {types:?}");
        let flags = f.supportedPlaybackTransformationFlags;
        println!("  playback transformations {flags:#x}");
        let init = f.initializeARAWithConfiguration;
        let make = f.createDocumentControllerWithDocument;
        assert!(init.is_some() && make.is_some(), "factory functions missing");
        assert!(size >= af2_ara::sys::kARAFactoryMinSize, "factory too small: {size}");
        release(obj);

        // The audio class should answer for the ARA entry point.
        for c in classes.iter().filter(|c| c.category == "Audio Module Class") {
            let mut comp = std::ptr::null_mut();
            let r = module.factory.createInstance(
                c.cid.as_ptr().cast(),
                vst3::Steinberg::FUnknown_iid.as_ptr().cast(),
                &mut comp,
            );
            assert!(r == kResultOk && !comp.is_null(), "{} could not be created", c.name);
            let u = comp as *mut FUnknown;
            let mut ep = std::ptr::null_mut();
            let r1 = ((*(*u).vtbl).queryInterface)(u, IPlugInEntryPoint_iid.as_ptr().cast(), &mut ep);
            if r1 == kResultOk {
                release(ep);
            }
            let mut ep2 = std::ptr::null_mut();
            let r2 =
                ((*(*u).vtbl).queryInterface)(u, IPlugInEntryPoint2_iid.as_ptr().cast(), &mut ep2);
            if r2 == kResultOk {
                release(ep2);
            }
            println!(
                "{}: IPlugInEntryPoint {}, IPlugInEntryPoint2 {}",
                c.name,
                r1 == kResultOk,
                r2 == kResultOk
            );
            assert!(r1 == kResultOk, "{} offers no ARA entry point", c.name);
            release(comp);
        }
    }
}

/// Describes two clips to a real ARA plug-in, binds an instance and has
/// it play one: its input is silence, so what comes out came through ARA.
#[test]
#[ignore]
fn a_real_ara_plugin_plays_a_clip_from_its_document() {
    use af2_vst3::host::ara::{Document, Factory, Samples};
    use af2_vst3::host::plugin::Plugin;
    use std::sync::Arc;
    use std::time::Duration;

    let Some(b) = std::env::var_os("AF2_ARA_VST3") else {
        return;
    };
    af2_vst3::host::init_com();
    let module = Arc::new(Module::open(&PathBuf::from(b)).expect("opens"));
    let factory = Factory::of(&module).expect("ARA factory");
    println!("{} stores its documents as {}", factory.name(), factory.archive_id());
    let mut doc = Document::new(factory, "Probe").expect("document");
    doc.track(1, "Guide", 0);
    doc.track(2, "Dub", 1);
    let rate = 48_000.0;
    let n = 96_000;
    // Bursts of a sung-like tone; the dub comes 30 ms late.
    let voice = |delay: usize| -> Vec<f32> {
        (0..n)
            .map(|i: usize| {
                let t = i as f64 / rate;
                let j = i.saturating_sub(delay) as f64 / rate;
                let on = i >= delay && (j * 2.0).fract() < 0.6;
                if on { (0.3 * (2.0 * std::f64::consts::PI * 220.0 * t).sin()) as f32 } else { 0.0 }
            })
            .collect()
    };
    let guide = voice(0);
    let dub = voice(1440);
    doc.source(1, "Guide", Arc::new(Samples { rate, channels: vec![guide.clone(), guide] }));
    doc.source(2, "Dub", Arc::new(Samples { rate, channels: vec![dub.clone(), dub] }));
    doc.clip(1, 1, 1, 0.0, 2.0, 0.0);
    doc.clip(2, 2, 2, 0.0, 2.0, 0.0);

    let cid = module.audio_classes()[0].cid;
    let mut bound = None;
    let (plugin, mut audio, _loaded) = Plugin::load_bound(
        &module,
        &cid,
        rate,
        None,
        &[],
        &|s| println!("  {s}"),
        &mut |c| bound = doc.bind(c),
    )
    .expect("loads");
    let bound = bound.expect("binds to the document");
    bound.add_region(&doc, 2);
    for _ in 0..100 {
        doc.idle();
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("analysis {:?}", doc.host.progress.lock().unwrap());

    let block = 512;
    let silence = vec![0.0f32; block * 2];
    let mut out = vec![0.0f32; block * 2];
    let mut energy = 0.0f64;
    let mut t = 0i64;
    while (t as usize) < n {
        audio.set_time(t);
        audio.process(&silence, None, &[], &[], &mut out);
        energy += out.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>();
        t += block as i64;
    }
    let rms = (energy / (n * 2) as f64).sqrt();
    println!("ARA playback RMS {rms:.4} (the dub alone is about 0.16)");
    let archive = doc.store();
    println!("archive: {:?} bytes", archive.as_ref().map(|a| a.len()));
    bound.remove_region(&doc, 2);
    drop(audio);
    drop(plugin);
    drop(doc);
    assert!(rms > 0.01, "nothing played through ARA");
}
