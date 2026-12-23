// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Reads the ARA factory of a real installed plug-in (ignored by default):
//! `AF2_ARA_VST3="C:\...\VocAlign6Pro.vst3" cargo test -p af2-vst3 --test ara_probe -- --ignored --nocapture`
//! It finds the bundle's ARA main factory class, asks it for the ARA
//! factory, prints what the factory says and checks that the plug-in's
//! audio class offers the ARA entry point. ARA itself is not started.

// It opens a plug-in window, which only the Windows host has.
#![cfg(windows)]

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
    if std::env::var_os("AF2_ARA_ONE_CLIP").is_none() {
        doc.clip(1, 1, 1, 0.0, 2.0, 0.0);
    }
    doc.clip(2, 2, 2, 0.0, 2.0, 0.0);

    if std::env::var_os("AF2_ARA_STORE_EARLY").is_some() {
        println!("early store, no plug-in bound: {:?}", doc.store().map(|a| a.len()));
    }
    let cid = module.audio_classes()[0].cid;
    let mut bound = None;
    let (plugin, mut audio, _loaded) = Plugin::load_bound(
        &module,
        &cid,
        rate,
        None,
        &[],
        &|s| println!("  {s}"),
        &mut |c| {
            bound = doc.bind(c);
            // Strict ARA order: regions go to the renderer before the
            // plug-in is ever switched on.
            if std::env::var_os("AF2_ARA_EARLY_REGION").is_some() {
                if let Some(b) = &bound {
                    b.add_region(&doc, 2);
                }
            }
        },
    )
    .expect("loads");
    let bound = bound.expect("binds to the document");
    println!("{}", bound.describe());
    if std::env::var_os("AF2_ARA_CHANNEL").is_some() {
        plugin.set_channel("2", "Dub", 1);
    }
    if std::env::var_os("AF2_ARA_EARLY_REGION").is_some() {
    } else if std::env::var_os("AF2_ARA_INACTIVE").is_some() {
        audio.inactive(|| bound.add_region(&doc, 2));
    } else {
        bound.add_region(&doc, 2);
    }
    println!("analyzeable types: {}", factory_types(&doc));
    if std::env::var_os("AF2_ARA_ANALYZE").is_some() {
        doc.analyze(2);
    }
    if std::env::var_os("AF2_ARA_SELECT").is_some() {
        bound.select(&doc, &[2]);
    }
    let _window = if std::env::var_os("AF2_ARA_GUI").is_some() {
        let c = plugin.controller.clone().expect("controller");
        Some(af2_vst3::host::editor::Window::open(&c, "ARA probe", 0, false, plugin.edits.clone()).expect("window"))
    } else {
        None
    };
    let wait = std::env::var("AF2_ARA_WAIT").ok().and_then(|v| v.parse().ok()).unwrap_or(100);
    for k in 0..wait {
        doc.idle();
        af2_vst3::host::editor::pump_messages();
        std::thread::sleep(Duration::from_millis(20));
        // With the window open: select again once it is up.
        if k == 50 && std::env::var_os("AF2_ARA_GUI").is_some() {
            bound.select(&doc, &[2]);
        }
    }
    println!("analysis {:?}", doc.host.progress.lock().unwrap());
    println!("samples read {}", af2_vst3::host::ara::READS.load(std::sync::atomic::Ordering::Relaxed));

    let block = 512;
    // Loud noise in: an ARA playback renderer plays its regions in place
    // of its input, so this must not come out.
    let mut seed = 9u32;
    let silence: Vec<f32> = (0..block * 2)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed as f32 / u32::MAX as f32 - 0.5) * 1.6
        })
        .collect();
    let mut out = vec![0.0f32; block * 2];
    let mut energy = 0.0f64;
    let mut t = 0i64;
    let playing = std::env::var_os("AF2_ARA_PLAYING").is_some();
    if playing {
        audio.follows = true;
    }
    let passes = if playing { 4 } else { 1 };
    for _ in 0..passes - 1 {
        let mut t = 0i64;
        while (t as usize) < n {
            audio.transport(t as f64 / rate, true);
            audio.process(&silence, None, &[], &[], &mut out);
            t += block as i64;
            doc.idle();
            af2_vst3::host::editor::pump_messages();
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    println!("samples read after playing {}", af2_vst3::host::ara::READS.load(std::sync::atomic::Ordering::Relaxed));
    while (t as usize) < n {
        if playing {
            audio.transport(t as f64 / rate, true);
        }
        audio.set_time(t);
        audio.process(&silence, None, &[], &[], &mut out);
        energy += out.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>();
        t += block as i64;
    }
    let rms = (energy / (n * 2) as f64).sqrt();
    println!("ARA playback RMS {rms:.4} (the dub alone is about 0.16)");
    println!("samples read {}", af2_vst3::host::ara::READS.load(std::sync::atomic::Ordering::Relaxed));
    let archive = doc.store();
    println!("archive: {:?} bytes", archive.as_ref().map(|a| a.len()));
    bound.remove_region(&doc, 2);
    println!("region removed");
    drop(audio);
    println!("audio dropped");
    drop(plugin);
    println!("plug-in dropped");
    drop(doc);
    println!("document dropped");
    assert!(rms > 0.01, "nothing played through ARA");
}

/// The app's way: through a host process, the document described over
/// the pipe and the plug-in loaded on the dub's track, played by the
/// timeline position sent with each block.
#[test]
#[ignore]
fn a_real_ara_plugin_plays_its_track_through_a_host_process() {
    use af2_vst3::client::{Conn, Plug};
    use af2_vst3::protocol::{Message, Request};
    use std::time::Duration;

    let Some(b) = std::env::var_os("AF2_ARA_VST3") else {
        return;
    };
    let bundle = PathBuf::from(b);
    let cid = {
        let m = Module::open(&bundle).expect("opens");
        m.audio_classes()[0].hex()
    };
    let path = bundle.to_string_lossy().into_owned();
    let host = PathBuf::from(env!("CARGO_BIN_EXE_af2-plughost"));
    let conn = Conn::spawn(&host).expect("host starts");
    let rate = 48_000.0;
    let n = 96_000usize;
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
    let (g, d) = (voice(0), voice(1440));
    for (id, name) in [(1, "Guide"), (2, "Dub")] {
        conn.ara(&Request::AraTrack { path: path.clone(), id, name: name.into(), order: id as i32 })
            .expect("track");
    }
    conn.send_samples(&path, 1, rate, &[g.clone(), g]).expect("guide audio");
    conn.ara(&Request::AraSource { path: path.clone(), id: 1, name: "Guide".into() }).expect("guide");
    conn.send_samples(&path, 2, rate, &[d.clone(), d]).expect("dub audio");
    conn.ara(&Request::AraSource { path: path.clone(), id: 2, name: "Dub".into() }).expect("dub");
    for (id, track) in [(10, 1), (20, 2)] {
        conn.ara(&Request::AraClip {
            path: path.clone(),
            id,
            source: track,
            track,
            offset: 0.0,
            duration: 2.0,
            start: 0.0,
        })
        .expect("clip");
    }
    let p = Plug::load_ara(&conn, &bundle, &cid, rate as u32, None, vec![], Some(2)).expect("loads");
    assert!(p.info.ara, "bound to the document");
    // Selecting a clip reaches the bound copy's editor view.
    let r = conn.ara(&Request::AraSelect { path: path.clone(), clips: vec![2] }).expect("select");
    assert!(matches!(r, af2_vst3::protocol::Message::Ok), "{r:?}");

    let block = 512;
    let noise: Vec<f32> = (0..block * 2).map(|i| if i % 2 == 0 { 0.8 } else { -0.8 }).collect();
    let mut out = Vec::new();
    let mut bytes = Vec::new();
    let mut run = |playing: bool| -> f64 {
        let mut energy = 0.0;
        let mut t = 0usize;
        while t < n {
            let at = t as f64 / rate;
            p.process_events(block, Some(&noise), None, &[], &[], &mut out, &mut bytes, Duration::from_secs(10), Some((at, playing)))
                .expect("plays");
            energy += out.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>();
            t += block;
        }
        (energy / (n * 2) as f64).sqrt()
    };
    let playing = run(true);
    let stopped = run(false);
    println!("through the host: playing RMS {playing:.4}, stopped RMS {stopped:.4}");
    match conn.ara(&Request::AraStore { path: path.clone() }) {
        Ok(Message::State { data }) => println!("archive {} base64 chars", data.len()),
        other => println!("archive: {other:?}"),
    }
    assert!((playing - 0.16).abs() < 0.03, "the dub plays: {playing}");
    // Stopped, it plays no clips: its input passes, as when monitoring.
    assert!((stopped - 0.8).abs() < 0.05, "no clip while stopped: {stopped}");

    // A second copy on the same track while the first lives (an offline
    // render's): does it play the track's clips too?
    if std::env::var_os("AF2_ARA_SECOND").is_some() {
        let state = p.state().ok();
        let p2 = Plug::load_ara(&conn, &bundle, &cid, rate as u32, state, vec![], Some(2)).expect("second loads");
        println!("second copy bound: {}", p2.info.ara);
        let mut out2 = Vec::new();
        let mut bytes2 = Vec::new();
        let mut energy = 0.0;
        let mut t = 0usize;
        while t < n {
            let at = t as f64 / rate;
            p2.process_events(block, Some(&noise), None, &[], &[], &mut out2, &mut bytes2, Duration::from_secs(10), Some((at, true)))
                .expect("plays");
            energy += out2.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>();
            t += block;
        }
        let second = (energy / (n * 2) as f64).sqrt();
        let first_again = run(true);
        println!("second copy playing RMS {second:.4}; first copy again {first_again:.4}");
    }
}

fn factory_types(doc: &af2_vst3::host::ara::Document) -> String {
    let i = &doc.factory.info;
    let (n, p) = (i.analyzeableContentTypesCount, i.analyzeableContentTypes);
    if p.is_null() {
        return "none".into();
    }
    let v: Vec<i32> = (0..n).map(|k| unsafe { std::ptr::read_unaligned(p.add(k)) }).collect();
    let f = i.supportedPlaybackTransformationFlags;
    { let sz = i.structSize; format!("{v:?}, transformations {f:#x}, size {sz}") }
}
