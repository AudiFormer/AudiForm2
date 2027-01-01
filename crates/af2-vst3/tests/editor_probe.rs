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

/// Opens a real VST3's window with the preset bar, saves a throwaway
/// preset, clicks Next and Power on the bar, loads what Next picked, and
/// holds the window open for a look. Removes the preset after. Ignored:
/// `AF2_BAR_VST3=<.vst3>`, `AF2_BAR_HOLD=<seconds>`.
#[cfg(windows)]
#[test]
#[ignore]
fn the_window_bar_steps_through_presets() {
    use af2_vst3::host::com::Edit;
    use af2_vst3::host::editor;
    let Some(b) = std::env::var_os("AF2_BAR_VST3") else {
        return;
    };
    let hold: u64 = std::env::var("AF2_BAR_HOLD").ok().and_then(|v| v.parse().ok()).unwrap_or(4);
    af2_vst3::host::init_com();
    let module = Arc::new(Module::open(&PathBuf::from(b)).expect("opens"));
    let class = module.audio_classes().into_iter().next().expect("a class");
    let (p, _a, _l) = Plugin::load(&module, &class.cid, 48_000.0, None, &[], &|_| {}).expect("loads");
    let c = p.controller.clone().expect("a controller");
    let w = editor::Window::open(&c, "Bar probe", 0, false, p.edits.clone()).expect("a window");
    let folder = af2_vst3::presets::user_folder(&p.vendor, &p.name).expect("a folder");
    let had_folder = folder.exists();
    let path = folder.join("AF2 Bar Probe.vstpreset");
    af2_vst3::presets::save(&path, &p.cid_hex, &p.state().expect("state")).expect("saves");
    w.set_presets(
        af2_vst3::presets::Kind::Vst3(p.cid_hex.clone()),
        Some(folder.clone()),
        None,
    );
    let pump = |ms: u64| {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < end {
            editor::pump_messages();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    pump(300);
    w.click("next");
    w.click("power");
    let edits: Vec<Edit> = std::mem::take(&mut *p.edits.lock().unwrap());
    println!("edits: {edits:?}");
    let picked = edits.iter().find_map(|e| match e {
        Edit::LoadPreset(p) => Some(p.clone()),
        _ => None,
    });
    let bypass = edits.iter().any(|e| *e == Edit::Bypass(true));
    let loaded = picked.as_ref().map(|q| {
        let (cid, blob) = af2_vst3::presets::read(q).expect("reads");
        assert!(af2_vst3::presets::matches(&cid, &p.cid_hex));
        p.set_state(&blob)
    });
    if let Some(q) = &picked {
        w.set_preset(Some(q));
    }
    w.set_bypassed(false);
    pump(hold * 1000);
    drop(w);
    let _ = std::fs::remove_file(&path);
    if !had_folder {
        let _ = std::fs::remove_dir(&folder);
        if let Some(v) = folder.parent() {
            let _ = std::fs::remove_dir(v);
        }
    }
    assert_eq!(picked.as_deref(), Some(path.as_path()), "Next picks the preset");
    assert!(bypass, "Power switches it off");
    assert!(matches!(loaded, Some(Ok(()))), "the preset loads: {loaded:?}");
}

/// The keys for the open file on a real VST3's window: none at first, then
/// Apply, then Add to Rack beside it, and what clicking them says. Holds
/// the window for a look. Ignored: `AF2_BAR_VST3=<.vst3>`,
/// `AF2_BAR_HOLD=<seconds>`.
#[cfg(windows)]
#[test]
#[ignore]
fn the_window_bar_has_the_files_keys() {
    use af2_vst3::host::com::Edit;
    use af2_vst3::host::editor;
    let Some(b) = std::env::var_os("AF2_BAR_VST3") else {
        return;
    };
    let hold: u64 = std::env::var("AF2_BAR_HOLD").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
    af2_vst3::host::init_com();
    let module = Arc::new(Module::open(&PathBuf::from(b)).expect("opens"));
    let class = module.audio_classes().into_iter().next().expect("a class");
    let (p, _a, _l) = Plugin::load(&module, &class.cid, 48_000.0, None, &[], &|_| {}).expect("loads");
    let c = p.controller.clone().expect("a controller");
    let w = editor::Window::open(&c, "Keys probe", 0, false, p.edits.clone()).expect("a window");
    w.set_presets(af2_vst3::presets::Kind::Vst3(p.cid_hex.clone()), None, None);
    let clicked = |keys: u8| {
        w.set_keys(keys);
        p.edits.lock().unwrap().clear();
        w.click("apply");
        w.click("rack");
        let e = std::mem::take(&mut *p.edits.lock().unwrap());
        e.into_iter().filter(|e| matches!(e, Edit::Key(_))).collect::<Vec<_>>()
    };
    assert!(clicked(0).is_empty());
    assert_eq!(clicked(1), [Edit::Key(false)]);
    assert_eq!(clicked(2), [Edit::Key(false), Edit::Key(true)]);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(hold);
    while std::time::Instant::now() < end {
        editor::pump_messages();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
