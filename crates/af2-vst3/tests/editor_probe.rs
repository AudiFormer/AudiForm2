//! Loads one class of a real plug-in and says whether it has a
//! controller (its window). Ignored: `AF2_ED_VST3=<.vst3>`,
//! `AF2_ED_CID=<32 hex>`.

use std::path::PathBuf;
use std::sync::Arc;

use af2_vst3::host::module::Module;
use af2_vst3::host::plugin::Plugin;

#[test]
#[ignore]
fn a_plugin_class_has_a_window() {
    let (Some(b), Some(cid)) = (std::env::var_os("AF2_ED_VST3"), std::env::var("AF2_ED_CID").ok()) else {
        return;
    };
    af2_vst3::host::init_com();
    let module = Arc::new(Module::open(&PathBuf::from(b)).expect("opens"));
    let want: Vec<u8> = (0..16).map(|i| u8::from_str_radix(&cid[i * 2..i * 2 + 2], 16).unwrap()).collect();
    let class = module
        .audio_classes()
        .into_iter()
        .find(|c| c.cid[..] == want[..])
        .expect("class in the bundle");
    let r = Plugin::load(&module, &class.cid, 48_000.0, None, &[], &|s| println!("  stage: {s}"));
    match r {
        Ok((p, _a, l)) => println!("loaded: controller {}, has_editor {}", p.controller.is_some(), l.has_editor),
        Err(e) => println!("failed: {e}"),
    }
}

/// Scans a whole real bundle the way the app does (in batches) and counts
/// the plug-ins read with a window and controls. Ignored:
/// `AF2_ED_BUNDLE=<.vst3>`.
#[test]
#[ignore]
fn a_big_bundle_scans_every_plugin_with_its_window() {
    let Some(b) = std::env::var_os("AF2_ED_BUNDLE") else {
        return;
    };
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_af2-plughost"));
    let t = std::time::Instant::now();
    let r = af2_vst3::registry::scan_bundle(
        &exe,
        &PathBuf::from(b),
        af2_vst3::registry::SCAN_TIMEOUT,
        &std::sync::atomic::AtomicBool::new(false),
    );
    let with = r.classes.iter().filter(|c| c.has_editor).count();
    let ctl = r.classes.iter().filter(|c| !c.params.is_empty()).count();
    let late: Vec<&str> = r.classes.iter().filter(|c| !c.has_editor).map(|c| c.name.as_str()).take(20).collect();
    println!("{} plug-ins in {:.0} s: {with} with a window, {ctl} with controls; done {}, error {:?}", r.classes.len(), t.elapsed().as_secs_f64(), r.done, r.error);
    println!("without a window: {late:?}");
    for c in r.classes.iter().filter(|c| c.note.is_some()) {
        println!("noted: {} - {:?}", c.name, c.note);
    }
    for n in ["Vitamin Mono", "Vitamin Stereo"] {
        if let Some(c) = r.classes.iter().find(|c| c.name == n) {
            println!("{n}: window {}, {} controls", c.has_editor, c.params.len());
        }
    }
}
