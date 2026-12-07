// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Linux hosting against real plug-ins installed from the system's
//! packages (ignored by default; each plug-in that is not installed is
//! skipped):
//! `cargo test -p af2-vst3 --test linux -- --ignored --nocapture`
//!
//! Surge XT and Dragonfly Reverb in VST3, VST 2 and CLAP, and amsynth
//! (VST 2), where Arch, Debian and Fedora put them. Each is scanned in a
//! scan process and run in a host process as the app runs it: an effect
//! must ring on after an impulse, an instrument must sound for a note,
//! a control set must change the sound and survive a settings round
//! trip.
//!
//! The window tests need an X11 display too (DISPLAY; XWayland on a
//! Wayland desktop) and are skipped without one. Each window is open a
//! few seconds, does not take the keyboard (`AF2_PLUGIN_NO_FOCUS`), and
//! is gone when its test ends.
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use af2_vst3::client::{Conn, Plug};
use af2_vst3::protocol::{ClassInfo, NoteEvent, Request, Timed};
use af2_vst3::registry::{find_bundles, scan_bundle, standard_folders};

const RATE: u32 = 48_000;
const BLOCK: usize = 512;
const WAIT: Duration = Duration::from_secs(10);

fn host() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_af2-plughost"))
}

/// The first of `paths` that is installed.
fn installed(paths: &[&str]) -> Option<PathBuf> {
    let p = paths.iter().map(PathBuf::from).find(|p| p.exists());
    if p.is_none() {
        eprintln!("skipped (not installed): {}", paths[0]);
    }
    p
}

fn vst3(name: &str) -> Vec<String> {
    ["/usr/lib/vst3", "/usr/lib64/vst3", "/usr/local/lib/vst3"]
        .iter()
        .map(|d| format!("{d}/{name}.vst3"))
        .collect()
}

fn vst2(name: &str) -> Vec<String> {
    [
        "/usr/lib/vst",
        "/usr/lib64/vst",
        "/usr/lib/lxvst",
        "/usr/local/lib/vst",
    ]
    .iter()
    .map(|d| format!("{d}/{name}.so"))
    .collect()
}

fn clap(name: &str) -> Vec<String> {
    ["/usr/lib/clap", "/usr/lib64/clap", "/usr/local/lib/clap"]
        .iter()
        .map(|d| format!("{d}/{name}.clap"))
        .collect()
}

fn find(paths: &[String]) -> Option<PathBuf> {
    installed(&paths.iter().map(String::as_str).collect::<Vec<_>>())
}

/// Scans `bundle` and returns the class named `name`, read in full.
fn scanned(bundle: &Path, name: &str) -> ClassInfo {
    let r = scan_bundle(
        &host(),
        bundle,
        Duration::from_secs(60),
        &AtomicBool::new(false),
    );
    assert!(r.done && r.error.is_none(), "{}: {r:?}", bundle.display());
    let c = r
        .classes
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("{name} in {}: {:?}", bundle.display(), r.classes))
        .clone();
    assert!(c.note.is_none(), "{name} read in full: {:?}", c.note);
    assert!(!c.params.is_empty(), "{name} has controls");
    // Its own window where an X11 display answers; generic controls in
    // the app otherwise.
    assert_eq!(
        c.has_editor,
        af2_vst3::host::editor::opens(),
        "{name}: a window exactly when there is a display"
    );
    c
}

fn energy(v: &[f32]) -> f64 {
    v.iter().map(|x| f64::from(*x).powi(2)).sum()
}

fn impulse() -> Vec<f32> {
    let mut v = vec![0.0; BLOCK * 2];
    v[0] = 1.0;
    v[1] = 1.0;
    v
}

/// The impulse, then silence: every block's output, joined.
fn ring(p: &Plug, blocks: usize) -> Vec<f32> {
    let silence = vec![0.0; BLOCK * 2];
    let (mut out, mut bytes, mut all) = (Vec::new(), Vec::new(), Vec::new());
    for k in 0..blocks {
        let input = if k == 0 { impulse() } else { silence.clone() };
        let ran = p.process(&input, None, &[], &mut out, &mut bytes, WAIT);
        assert_eq!(ran, Ok(true), "block {k} ran");
        assert!(out.iter().all(|v| v.is_finite()), "block {k} finite");
        all.extend_from_slice(&out);
    }
    all
}

/// The formats of Dragonfly Room Reverb that are installed.
fn room_reverbs() -> Vec<(PathBuf, &'static str)> {
    [
        (find(&vst3("DragonflyRoomReverb")), "VST3"),
        (find(&vst2("DragonflyRoomReverb-vst")), "VST2"),
        (find(&clap("DragonflyRoomReverb")), "CLAP"),
    ]
    .into_iter()
    .filter_map(|(p, f)| Some((p?, f)))
    .collect()
}

#[test]
#[ignore]
fn standard_folders_and_bundles_are_found() {
    let folders = standard_folders();
    for f in ["/usr/lib/vst3", "/usr/local/lib/vst3", "/usr/lib/clap"] {
        assert!(folders.contains(&PathBuf::from(f)), "{f} in {folders:?}");
    }
    if Path::new("/usr/lib/vst").is_dir() {
        assert!(folders.contains(&PathBuf::from("/usr/lib/vst")));
        let found = find_bundles(Path::new("/usr/lib/vst"));
        for p in &found {
            assert_eq!(p.extension().unwrap(), "so", "{}", p.display());
        }
        if let Some(a) = find(&vst2("amsynth_vst")) {
            assert!(found.contains(&a), "{found:?}");
        }
    }
    for dir in ["/usr/lib/vst3", "/usr/lib/clap"] {
        for b in find_bundles(Path::new(dir)) {
            let lib = af2_vst3::host::module::library_path(&b);
            assert!(
                af2_vst3::elf::is_elf(&lib),
                "{} has a Linux library",
                b.display()
            );
        }
    }
}

#[test]
#[ignore]
fn installed_plugins_scan_with_names_and_kinds() {
    let all: Vec<(Vec<String>, &str, bool, &str)> = vec![
        (vst3("Surge XT"), "Surge XT", true, ""),
        (vst3("Surge XT Effects"), "Surge XT Effects", false, ""),
        (
            vst3("DragonflyRoomReverb"),
            "Dragonfly Room Reverb",
            false,
            "",
        ),
        (
            vst3("DragonflyHallReverb"),
            "Dragonfly Hall Reverb",
            false,
            "",
        ),
        (
            vst3("DragonflyPlateReverb"),
            "Dragonfly Plate Reverb",
            false,
            "",
        ),
        (vst2("amsynth_vst"), "amsynth", true, "VST2"),
        (
            vst2("DragonflyRoomReverb-vst"),
            "Dragonfly Room Reverb",
            false,
            "VST2",
        ),
        (
            vst2("DragonflyHallReverb-vst"),
            "Dragonfly Hall Reverb",
            false,
            "VST2",
        ),
        (clap("Surge XT"), "Surge XT", true, "CLAP"),
        (clap("Surge XT Effects"), "Surge XT Effects", false, "CLAP"),
        (
            clap("DragonflyRoomReverb"),
            "Dragonfly Room Reverb",
            false,
            "CLAP",
        ),
        (
            clap("DragonflyPlateReverb"),
            "Dragonfly Plate Reverb",
            false,
            "CLAP",
        ),
    ];
    for (paths, name, instrument, format) in all {
        let Some(b) = find(&paths) else { continue };
        let c = scanned(&b, name);
        assert_eq!(c.instrument, instrument, "{name} ({format}) instrument");
        assert_eq!(c.format, format, "{name} format");
        if !instrument {
            assert!(
                c.sub_categories.starts_with("Fx"),
                "{name}: {}",
                c.sub_categories
            );
        }
        println!(
            "{format:4} {name}: {} controls, {}",
            c.params.len(),
            c.sub_categories
        );
    }
}

#[test]
#[ignore]
fn a_reverb_rings_after_an_impulse_in_every_format() {
    for (b, format) in room_reverbs() {
        let c = scanned(&b, "Dragonfly Room Reverb");
        let conn = Conn::spawn(&host()).unwrap();
        let p = Plug::load(&conn, &b, &c.cid, RATE, None, vec![]).unwrap();
        let out = ring(&p, 40);
        // Well after the dry impulse (and any latency): the tail.
        let tail = energy(&out[BLOCK * 2 * 8..]);
        println!("{format}: tail energy {tail:.4}");
        assert!(tail > 1e-4, "{format}: it rings on ({tail})");
        assert!(out.iter().all(|v| v.abs() < 4.0), "{format}: no blow-up");
    }
}

#[test]
#[ignore]
fn a_control_changes_the_sound_and_survives_a_settings_round_trip() {
    for (b, format) in room_reverbs() {
        let c = scanned(&b, "Dragonfly Room Reverb");
        let dry = c
            .params
            .iter()
            .find(|p| p.title == "Dry Level")
            .unwrap_or_else(|| panic!("{format}: {:?}", c.params));
        let late = c.params.iter().find(|p| p.title == "Late Level").unwrap();
        let conn = Conn::spawn(&host()).unwrap();
        let plain = Plug::load(&conn, &b, &c.cid, RATE, None, vec![]).unwrap();
        let set = Plug::load(&conn, &b, &c.cid, RATE, None, vec![]).unwrap();
        // Read: the controls and their defaults came with the load.
        assert_eq!(set.info.params.len(), c.params.len(), "{format}");
        // Set: no dry signal, the most reverb.
        set.request(&Request::SetParams {
            changes: vec![(dry.id, 0.0), (late.id, 1.0)],
        })
        .unwrap();
        let a = ring(&plain, 12);
        let s = ring(&set, 12);
        // The first frames: the dry impulse is there in one, gone in the
        // other.
        assert!(a[0].abs() > 0.3, "{format}: dry impulse ({})", a[0]);
        assert!(s[0].abs() < 0.05, "{format}: dry turned off ({})", s[0]);
        assert!(
            energy(&s[BLOCK * 2 * 4..]) > energy(&a[BLOCK * 2 * 4..]),
            "{format}: more tail"
        );
        // Its settings, into a fresh copy: it sounds as the one set.
        let state = set.state().unwrap();
        assert!(!state.is_empty(), "{format}: settings");
        let back = Plug::load(&conn, &b, &c.cid, RATE, Some(state.clone()), vec![]).unwrap();
        let r = ring(&back, 12);
        assert!(
            r[0].abs() < 0.05,
            "{format}: dry still off after reload ({})",
            r[0]
        );
        let (es, er) = (energy(&s), energy(&r));
        assert!(
            (es - er).abs() <= es * 0.05 + 1e-6,
            "{format}: same sound ({es} vs {er})"
        );
        // And settings set on a running copy take too.
        plain.set_state(&state).unwrap();
        plain.request(&Request::Reset).unwrap();
        let p2 = ring(&plain, 2);
        assert!(p2[0].abs() < 0.05, "{format}: set_state took ({})", p2[0]);
        if format == "CLAP" {
            // CLAP plug-ins word their own values.
            let t = back.texts(&[(dry.id, 0.5)]).unwrap();
            assert!(!t[0].is_empty(), "{format}: a value in words");
        }
        println!("{format}: settings {} bytes round-tripped", state.len());
    }
}

/// A note held for half a second, then let go: the output's energy.
fn play_note(p: &Plug, pitch: u8) -> (f64, f64) {
    let (mut out, mut bytes) = (Vec::new(), Vec::new());
    let blocks = RATE as usize / 2 / BLOCK;
    let (mut held, mut after) = (0.0, 0.0);
    for k in 0..blocks * 2 {
        let mut events = Vec::new();
        if k == 0 {
            events.push(Timed {
                offset: 0,
                event: NoteEvent::On {
                    pitch,
                    velocity: 0.9,
                    channel: 0,
                    tuning: 0.0,
                },
            });
        }
        if k == blocks {
            events.push(Timed {
                offset: 0,
                event: NoteEvent::Off { pitch, channel: 0 },
            });
        }
        let ran = p.process_events(BLOCK, None, None, &[], &events, &mut out, &mut bytes, WAIT);
        assert_eq!(ran, Ok(true), "block {k} ran");
        assert!(out.iter().all(|v| v.is_finite()));
        if k < blocks {
            held += energy(&out);
        } else {
            after += energy(&out);
        }
    }
    (held, after)
}

#[test]
#[ignore]
fn instruments_sound_for_a_note() {
    let all = [
        (find(&vst3("Surge XT")), "Surge XT", "VST3"),
        (find(&clap("Surge XT")), "Surge XT", "CLAP"),
        (find(&vst2("amsynth_vst")), "amsynth", "VST2"),
    ];
    for (b, name, format) in all {
        let Some(b) = b else { continue };
        let c = scanned(&b, name);
        assert!(c.instrument, "{name} ({format})");
        let conn = Conn::spawn(&host()).unwrap();
        let p = Plug::load(&conn, &b, &c.cid, RATE, None, vec![]).unwrap();
        // Silence before any note.
        let (mut out, mut bytes) = (Vec::new(), Vec::new());
        p.process_events(BLOCK, None, None, &[], &[], &mut out, &mut bytes, WAIT)
            .unwrap();
        let (held, after) = play_note(&p, 60);
        println!("{format} {name}: {held:.2} held, {after:.2} after release");
        assert!(held > 1.0, "{name} ({format}) sounds for a note ({held})");
        // Its settings round-trip too.
        let state = p.state().unwrap();
        let q = Plug::load(&conn, &b, &c.cid, RATE, Some(state), vec![]).unwrap();
        let (held2, _) = play_note(&q, 60);
        assert!(held2 > 1.0, "{name} ({format}) after reload ({held2})");
    }
}

/// Needs no plug-in, so it runs by default.
#[test]
fn a_host_ends_when_its_app_does() {
    // The host is started by a shell that then ends; the host must go too
    // (the app may be killed outright, so nothing tells the host). Its
    // input stays open, so it is not the pipe closing that ends it.
    let mut middle = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!(
            "sleep 30 | \"{}\" --plugin-host --parent $$ >/dev/null & echo $!",
            host().display()
        ))
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(middle.stdout.take().unwrap()),
        &mut line,
    )
    .unwrap();
    let pid: i32 = line.trim().parse().unwrap();
    let _ = middle.wait();
    let alive = |pid: i32| {
        Path::new(&format!("/proc/{pid}")).exists() && {
            // A zombie waiting to be reaped counts as gone.
            let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            !s.contains(") Z ")
        }
    };
    let t = std::time::Instant::now();
    while alive(pid) && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(pid), "the host ended with its parent");
}

// ---- Plug-in windows (X11) ---------------------------------------------------

mod x {
    use std::time::{Duration, Instant};

    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::*;
    use x11rb::rust_connection::RustConnection;

    /// A width and height, when given.
    pub type Size = Option<(u32, u32)>;

    pub struct X {
        pub c: RustConnection,
        pub root: Window,
        utf8: Atom,
        net_name: Atom,
        pub protocols: Atom,
        pub delete: Atom,
    }

    fn atom(c: &RustConnection, name: &str) -> Atom {
        c.intern_atom(false, name.as_bytes())
            .unwrap()
            .reply()
            .unwrap()
            .atom
    }

    impl X {
        pub fn connect() -> X {
            let (c, screen) = RustConnection::connect(None).unwrap();
            let root = c.setup().roots[screen].root;
            X {
                utf8: atom(&c, "UTF8_STRING"),
                net_name: atom(&c, "_NET_WM_NAME"),
                protocols: atom(&c, "WM_PROTOCOLS"),
                delete: atom(&c, "WM_DELETE_WINDOW"),
                c,
                root,
            }
        }

        fn title(&self, w: Window) -> String {
            let r = self
                .c
                .get_property(false, w, self.net_name, self.utf8, 0, 1024)
                .unwrap()
                .reply();
            r.map(|r| String::from_utf8_lossy(&r.value).into_owned())
                .unwrap_or_default()
        }

        pub fn children(&self, w: Window) -> Vec<Window> {
            self.c
                .query_tree(w)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|t| t.children)
                .unwrap_or_default()
        }

        /// The window titled `title` anywhere in the tree (window
        /// managers may put it inside a frame of theirs).
        pub fn find(&self, title: &str) -> Option<Window> {
            let mut todo = vec![self.root];
            while let Some(w) = todo.pop() {
                for k in self.children(w) {
                    if self.title(k) == title {
                        return Some(k);
                    }
                    todo.push(k);
                }
            }
            None
        }

        pub fn wait_for(&self, title: &str, within: Duration) -> Option<Window> {
            let t = Instant::now();
            loop {
                if let Some(w) = self.find(title) {
                    return Some(w);
                }
                if t.elapsed() > within {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        pub fn size(&self, w: Window) -> Option<(u16, u16)> {
            let g = self.c.get_geometry(w).ok()?.reply().ok()?;
            Some((g.width, g.height))
        }

        pub fn viewable(&self, w: Window) -> bool {
            self.c
                .get_window_attributes(w)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|a| a.map_state == MapState::VIEWABLE)
        }

        /// How many different pixel values window `w` shows (None when
        /// its picture cannot be read).
        pub fn colours(&self, w: Window) -> Option<usize> {
            let (wd, ht) = self.size(w)?;
            let img = self
                .c
                .get_image(ImageFormat::Z_PIXMAP, w, 0, 0, wd, ht, !0)
                .ok()?
                .reply()
                .ok()?;
            let px: std::collections::HashSet<&[u8; 4]> =
                img.data.as_chunks::<4>().0.iter().collect();
            Some(px.len())
        }

        /// Saves window `w`'s picture as a PPM file (for looking at).
        pub fn dump(&self, w: Window, path: &str) {
            let Some((wd, ht)) = self.size(w) else { return };
            let Some(img) = self
                .c
                .get_image(ImageFormat::Z_PIXMAP, w, 0, 0, wd, ht, !0)
                .ok()
                .and_then(|c| c.reply().ok())
            else {
                return;
            };
            let mut out = format!("P6 {wd} {ht} 255\n").into_bytes();
            for p in img.data.as_chunks::<4>().0 {
                out.extend_from_slice(&[p[2], p[1], p[0]]);
            }
            let _ = std::fs::write(path, out);
        }

        /// WM_NORMAL_HINTS' smallest and largest sizes, when set.
        pub fn size_hints(&self, w: Window) -> (Size, Size) {
            let r = self
                .c
                .get_property(
                    false,
                    w,
                    AtomEnum::WM_NORMAL_HINTS,
                    AtomEnum::WM_SIZE_HINTS,
                    0,
                    18,
                )
                .unwrap()
                .reply()
                .unwrap();
            let v: Vec<u32> = r.value32().map(|i| i.collect()).unwrap_or_default();
            if v.len() < 9 {
                return (None, None);
            }
            let min = (v[0] & 16 != 0).then_some((v[5], v[6]));
            let max = (v[0] & 32 != 0).then_some((v[7], v[8]));
            (min, max)
        }

        /// Clicks the close button, as far as the window knows.
        pub fn close(&self, w: Window) {
            let ev = ClientMessageEvent::new(32, w, self.protocols, [self.delete, 0, 0, 0, 0]);
            self.c
                .send_event(false, w, EventMask::NO_EVENT, ev)
                .unwrap();
            self.c.flush().unwrap();
        }

        /// Asks for the window to be `w` by `h` (the window manager
        /// decides, as when the user drags its edge).
        pub fn resize(&self, win: Window, w: u32, h: u32) {
            self.c
                .configure_window(win, &ConfigureWindowAux::new().width(w).height(h))
                .unwrap();
            self.c.flush().unwrap();
        }
    }
}

/// Blocks run in time, as the app's audio does, while `f` runs; the
/// slowest block's round trip.
fn with_audio<T>(p: &Plug, f: impl FnOnce() -> T) -> (T, Duration) {
    use std::sync::atomic::Ordering;
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        let audio = s.spawn(|| {
            let period = Duration::from_secs_f64(BLOCK as f64 / f64::from(RATE));
            let input = vec![0.0; BLOCK * 2];
            let (mut out, mut bytes) = (Vec::new(), Vec::new());
            let mut worst = Duration::ZERO;
            let mut next = std::time::Instant::now();
            while !stop.load(Ordering::Relaxed) {
                let t = std::time::Instant::now();
                let ran = p.process(&input, None, &[], &mut out, &mut bytes, WAIT);
                assert_eq!(ran, Ok(true), "a block ran");
                worst = worst.max(t.elapsed());
                next += period;
                if let Some(d) = next.checked_duration_since(std::time::Instant::now()) {
                    std::thread::sleep(d);
                }
            }
            worst
        });
        let r = f();
        stop.store(true, Ordering::Relaxed);
        (r, audio.join().unwrap())
    })
}

fn display_or_skip() -> bool {
    if !af2_vst3::host::editor::opens() {
        eprintln!("skipped (no X11 display)");
        return false;
    }
    // The windows these tests open leave the keyboard where it is.
    std::env::set_var("AF2_PLUGIN_NO_FOCUS", "1");
    true
}

fn open(p: &Plug, title: &str) {
    let r = p.request(&Request::OpenEditor {
        title: title.into(),
        owner: 0,
        bypassed: false,
    });
    assert!(
        matches!(r, Ok(af2_vst3::protocol::Message::Ok)),
        "{title}: {r:?}"
    );
}

fn until(within: Duration, mut f: impl FnMut() -> bool) -> bool {
    let t = std::time::Instant::now();
    while t.elapsed() < within {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    f()
}

/// Opens, checks, closes (both ways) and reopens plug-in `name`'s window
/// from `bundle`, while blocks run.
fn window_round(bundle: &Path, name: &str, format: &str) {
    use af2_vst3::client::Event;
    let c = scanned(bundle, name);
    assert!(c.has_editor, "{name} ({format}) has a window");
    let conn = Conn::spawn(&host()).unwrap();
    let p = Plug::load(&conn, bundle, &c.cid, RATE, None, vec![]).unwrap();
    let x = x::X::connect();
    let title = format!("AF2 window test: {name} ({format}) {}", std::process::id());
    let ((), worst) = with_audio(&p, || {
        open(&p, &title);
        let top = x
            .wait_for(&title, Duration::from_secs(5))
            .unwrap_or_else(|| panic!("{title}: its window"));
        assert!(
            until(Duration::from_secs(3), || x.viewable(top)),
            "{title}: shown"
        );
        // Ours: the view window, the plug-in's window inside it.
        let view = *x.children(top).first().expect("the view window");
        assert!(
            until(Duration::from_secs(3), || !x.children(view).is_empty()),
            "{title}: the plug-in's window is inside"
        );
        // Drawing and settling (some size themselves once shown); the
        // host sleeps meanwhile, unless the plug-in keeps it busy.
        let cpu = |pid: u32| -> u64 {
            let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            let f: Vec<&str> = s.rsplit(") ").next().unwrap_or("").split(' ').collect();
            f.get(11).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)
                + f.get(12).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)
        };
        let before = cpu(conn.pid());
        std::thread::sleep(Duration::from_millis(1200));
        println!(
            "{format} {name}: host busy {} ticks of 120 meanwhile",
            cpu(conn.pid()) - before
        );
        if let Ok(path) = std::env::var("AF2_WINDOW_DUMP") {
            x.dump(
                top,
                &format!("{path}/{format}-{}.ppm", name.replace(' ', "_")),
            );
        }
        let plug_win = *x.children(view).last().unwrap();
        let (tw, th) = x.size(top).unwrap();
        let (vw, vh) = x.size(view).unwrap();
        let (pw, ph) = x.size(plug_win).unwrap();
        println!("{format} {name}: window {tw}x{th}, view {vw}x{vh}, plug-in {pw}x{ph}");
        assert_eq!(tw, vw, "{title}: the view fills the width");
        assert!(th > vh, "{title}: the strip below the view");
        assert!(
            pw.abs_diff(vw) <= 2 && ph.abs_diff(vh) <= 2,
            "{title}: the window is the plug-in's size"
        );
        let colours = x.colours(plug_win).or_else(|| x.colours(view));
        println!("{format} {name}: {colours:?} colours drawn");
        assert!(
            colours.is_some_and(|n| n > 4),
            "{title}: the plug-in drew ({colours:?})"
        );
        let (min, max) = x.size_hints(top);
        if max.is_some() && max == min {
            println!("{format} {name}: fixed size");
            assert_eq!(
                max,
                Some((u32::from(tw), u32::from(th))),
                "{title}: fixed at its size"
            );
        } else {
            // Resizable: the user makes it bigger, the plug-in follows.
            let (w2, h2) = (u32::from(tw) + 120, u32::from(th) + 90);
            x.resize(top, w2, h2);
            let grew = until(Duration::from_secs(3), || {
                x.size(plug_win)
                    .is_some_and(|(w, h)| w > pw + 40 && h > ph + 30)
            });
            let now = (x.size(top), x.size(view), x.size(plug_win));
            println!("{format} {name}: resizable; asked {w2}x{h2}, now {now:?}");
            assert!(grew, "{title}: the plug-in followed the resize ({now:?})");
        }
        // Closed through the protocol: hidden (kept to show again fast).
        p.tell(&Request::CloseEditor);
        assert!(
            until(Duration::from_secs(3), || !x.viewable(top)),
            "{title}: hidden"
        );
        // Opened again: the same window.
        open(&p, &title);
        assert!(
            until(Duration::from_secs(3), || x.viewable(top)),
            "{title}: shown again"
        );
        assert_eq!(x.find(&title), Some(top), "{title}: the same window");
        // Closed with its close button.
        let _ = p.take_events();
        x.close(top);
        assert!(
            until(Duration::from_secs(3), || p
                .take_events()
                .iter()
                .any(|e| matches!(e, Event::EditorClosed))),
            "{title}: the app hears it was closed"
        );
        assert!(
            until(Duration::from_secs(3), || !x.viewable(top)),
            "{title}: hidden by its close button"
        );
        // Opened once more after the close button, then the plug-in
        // goes: its window goes with it.
        open(&p, &title);
        assert!(
            until(Duration::from_secs(3), || x.viewable(top)),
            "{title}: back"
        );
    });
    println!("{format} {name}: slowest block {worst:?}");
    assert!(
        worst < Duration::from_millis(60),
        "{name} ({format}): blocks kept coming while the window opened ({worst:?})"
    );
    let ran = ring(&p, 2);
    assert_eq!(ran.len(), BLOCK * 4, "{name} ({format}): still processing");
    p.request(&Request::Unload).unwrap();
    assert!(
        until(Duration::from_secs(3), || x.find(&title).is_none()),
        "{title}: destroyed with the plug-in"
    );
    assert!(conn.alive(), "{name} ({format}): the host lives on");
}

#[test]
#[ignore]
fn plugin_windows_open_draw_resize_close_and_reopen() {
    if !display_or_skip() {
        return;
    }
    let all = [
        (find(&vst3("Surge XT")), "Surge XT", "VST3"),
        (find(&clap("Surge XT")), "Surge XT", "CLAP"),
        (
            find(&vst3("DragonflyRoomReverb")),
            "Dragonfly Room Reverb",
            "VST3",
        ),
        (
            find(&vst2("DragonflyRoomReverb-vst")),
            "Dragonfly Room Reverb",
            "VST2",
        ),
        (
            find(&clap("DragonflyRoomReverb")),
            "Dragonfly Room Reverb",
            "CLAP",
        ),
        (find(&vst2("amsynth_vst")), "amsynth", "VST2"),
    ];
    let only = std::env::var("AF2_WINDOW_TEST").unwrap_or_default();
    for (b, name, format) in all {
        let Some(b) = b else { continue };
        if !only.is_empty() && !format!("{name} {format}").contains(&only) {
            continue;
        }
        window_round(&b, name, format);
    }
}

/// Without an X11 display (pure Wayland, no XWayland): plug-ins are
/// scanned as having no window, a request to open one is refused with a
/// message, and the host carries on. Runs this test again in a process
/// of its own without DISPLAY (skipped when Dragonfly Room Reverb is not
/// installed).
#[test]
fn without_a_display_windows_are_refused_cleanly() {
    const INNER: &str = "AF2_TEST_NO_DISPLAY";
    let Some(b) = find(&vst3("DragonflyRoomReverb")) else {
        return;
    };
    if std::env::var_os(INNER).is_none() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "without_a_display_windows_are_refused_cleanly",
                "--nocapture",
            ])
            .env(INNER, "1")
            .env_remove("DISPLAY")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{text}");
        assert!(text.contains("1 passed"), "{text}");
        return;
    }
    assert!(!af2_vst3::host::editor::opens());
    let c = scanned(&b, "Dragonfly Room Reverb");
    assert!(!c.has_editor, "no window without a display");
    let conn = Conn::spawn(&host()).unwrap();
    let p = Plug::load(&conn, &b, &c.cid, RATE, None, vec![]).unwrap();
    assert!(!p.info.has_editor);
    let r = p.request(&Request::OpenEditor {
        title: "AF2 no display".into(),
        owner: 0,
        bypassed: false,
    });
    println!("{r:?}");
    assert!(
        matches!(&r, Err(message) if message.contains("X11 display")),
        "{r:?}"
    );
    let out = ring(&p, 4);
    assert!(energy(&out) > 0.1, "it still processes");
    assert!(conn.alive());
}
