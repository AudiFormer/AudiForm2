// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Crash reports. Nothing leaves the computer by itself.
//!
//! While the program runs it records two things in `<data>/crashes`:
//!
//! - a panic hook writes `last-panic.txt` (the message, the place, a
//!   backtrace and a few notes such as the graphics card);
//! - a lock file, `running-<pid>.lock`, is held for as long as the program
//!   lives. The system lets go of the lock when the program ends, however it
//!   ends, so a lock nobody holds belongs to a run that never closed
//!   properly: a panic, a crash inside a driver or plug-in, a kill.
//!
//! At the next start, a lock nobody holds means the last run crashed. A
//! report is written to `crash-<time>.txt` from the panic file (when the run
//! recorded one) and the end of the audio log, and a window offers to copy
//! it, open a GitHub issue with it, or show the file. The user decides; the
//! program sends nothing. A panic that was caught and recovered from (an
//! audio callback, a plug-in) leaves the panic file but no stale lock, so it
//! never prompts.
//!
//! Reports hold no session or audio data. The home folder is written as `~`.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use egui::RichText;

use crate::i18n::tr;
use crate::state::State;

/// The last panic of the run.
const PANIC_FILE: &str = "last-panic.txt";
/// Reports kept in the folder; older ones are deleted.
const KEEP: usize = 10;
/// Lines of the audio log a report carries.
const LOG_LINES: usize = 40;
/// Where reports go.
const ISSUES: &str = "https://github.com/AudiFormer/AudiForm2/issues/new";
/// How much of a report the GitHub issue form is prefilled with (the
/// address has a length limit); the whole report is copied as well.
const ISSUE_EXCERPT: usize = 1500;

/// A report waiting for the user.
#[derive(Debug, Clone)]
pub struct Pending {
    pub path: PathBuf,
    pub text: String,
}

static DIR: OnceLock<PathBuf> = OnceLock::new();
static NOTES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
static LOCK: Mutex<Option<(File, PathBuf)>> = Mutex::new(None);
static PENDING: Mutex<Option<Pending>> = Mutex::new(None);
static LAST_PANIC_WRITE: AtomicU64 = AtomicU64::new(0);

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Begins crash handling: finds what the last run left behind, then marks
/// this run and hooks panics. Call once, early in `main`.
pub fn start(data: &Path) {
    let dir = data.join("crashes");
    let _ = DIR.set(dir.clone());
    let _ = std::fs::create_dir_all(&dir);
    let log = af2_engine::health::log_path().or_else(|| Some(data.join("audio.log")));
    for started in stale_runs(&dir) {
        let text = build_report(&dir, started, log.as_deref(), &system_summary());
        let path = dir.join(format!("crash-{}.txt", now()));
        if std::fs::write(&path, &text).is_ok() {
            prune(&dir, KEEP);
            *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = Some(Pending { path, text });
        }
    }
    acquire(&dir);
    install_hook();
}

/// The program is closing normally: this run is not a crash.
pub fn finish() {
    let held = LOCK.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some((file, path)) = held {
        drop(file);
        let _ = std::fs::remove_file(path);
    }
}

/// Adds a line ("graphics", "wgpu Vulkan ...") to the notes of a report.
pub fn note(key: &str, value: &str) {
    let mut n = NOTES.lock().unwrap_or_else(|e| e.into_inner());
    n.retain(|(k, _)| k != key);
    n.push((key.to_string(), value.to_string()));
}

/// The report waiting for the user, once.
pub fn take_pending() -> Option<Pending> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).take()
}

// ------------------------------------------------------------ the marker

/// Takes this run's lock file and holds it until [`finish`].
fn acquire(dir: &Path) {
    let path = dir.join(format!("running-{}.lock", std::process::id()));
    let Ok(mut f) = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&path)
    else {
        return;
    };
    if f.try_lock().is_err() {
        return;
    }
    let _ = write!(f, "{}", now());
    *LOCK.lock().unwrap_or_else(|e| e.into_inner()) = Some((f, path));
}

/// Start times of the runs that ended without [`finish`]: lock files nobody
/// holds. Their files are removed.
fn stale_runs(dir: &Path) -> Vec<u64> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("running-") && name.ends_with(".lock")) {
            continue;
        }
        let path = e.path();
        let Ok(mut f) = OpenOptions::new().read(true).write(true).open(&path) else {
            continue;
        };
        match f.try_lock() {
            Ok(()) => {
                let mut s = String::new();
                let _ = std::io::Read::read_to_string(&mut f, &mut s);
                out.push(s.trim().parse().unwrap_or(0));
                drop(f);
                let _ = std::fs::remove_file(&path);
            }
            // Held: another copy of the program is running.
            Err(TryLockError::WouldBlock) | Err(TryLockError::Error(_)) => {}
        }
    }
    out.sort_unstable();
    out
}

// -------------------------------------------------------------- the hook

fn install_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| record_panic(info)));
        prev(info);
    }));
}

fn record_panic(info: &std::panic::PanicHookInfo<'_>) {
    let Some(dir) = DIR.get() else { return };
    let thread = std::thread::current();
    let name = thread.name().unwrap_or("unnamed").to_string();
    // A panic that repeats (an audio callback every buffer) is written
    // once a second at most; the main thread's always is.
    let t = now();
    if name != "main" && LAST_PANIC_WRITE.swap(t, Ordering::Relaxed) == t {
        return;
    }
    let msg = info
        .payload()
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| info.payload().downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(no message)".into());
    let place = info
        .location()
        .map_or("unknown".to_string(), |l| format!("{}:{}", l.file(), l.line()));
    let mut s = format!("time: {t}\nthread: {name}\nmessage: {msg}\nat: {place}\n");
    if let Ok(n) = NOTES.try_lock() {
        for (k, v) in n.iter() {
            s.push_str(&format!("{k}: {v}\n"));
        }
    }
    s.push_str(&format!(
        "backtrace:\n{}\n",
        std::backtrace::Backtrace::force_capture()
    ));
    let _ = std::fs::write(dir.join(PANIC_FILE), s);
}

// ------------------------------------------------------------ the report

/// What this computer is, for the top of a report.
fn system_summary() -> String {
    let mut s = format!(
        "AudiForm 2 {} ({}{}, {} {})\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        if cfg!(debug_assertions) { ", debug build" } else { "" },
        std::env::consts::ARCH,
        std::env::consts::FAMILY,
    );
    let os = os_name();
    if !os.is_empty() {
        s.push_str(&format!("System: {os}\n"));
    }
    s
}

fn os_name() -> String {
    #[cfg(target_os = "linux")]
    {
        if let Ok(t) = std::fs::read_to_string("/etc/os-release") {
            for l in t.lines() {
                if let Some(v) = l.strip_prefix("PRETTY_NAME=") {
                    return v.trim_matches('"').to_string();
                }
            }
        }
    }
    #[cfg(windows)]
    {
        let mut c = std::process::Command::new("cmd");
        c.args(["/c", "ver"]);
        crate::updater::hidden(&mut c);
        if let Ok(o) = c.output() {
            return String::from_utf8_lossy(&o.stdout).trim().to_string();
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(o) = std::process::Command::new("sw_vers")
            .arg("-productVersion")
            .output()
        {
            return format!("macOS {}", String::from_utf8_lossy(&o.stdout).trim());
        }
    }
    String::new()
}

/// The report for a run that began at `started`.
fn build_report(dir: &Path, started: u64, log: Option<&Path>, summary: &str) -> String {
    let mut s = String::from("AudiForm 2 crash report\n=======================\n");
    s.push_str(summary);
    s.push_str(&format!("Run began: {started} (unix time)\n\n"));
    match std::fs::read_to_string(dir.join(PANIC_FILE)) {
        Ok(p) if panic_time(&p).is_some_and(|t| t >= started) => {
            s.push_str(
                "The run recorded a panic (the program may have recovered from it, and ended \
                 some other way):\n",
            );
            s.push_str(&p);
        }
        _ => s.push_str(
            "No panic was recorded. The program was ended from outside, or crashed inside \
             native code (a graphics or audio driver, or a plug-in).\n",
        ),
    }
    if let Some(lines) = log.and_then(|p| tail(p, LOG_LINES)) {
        s.push_str("\nAudio log (end):\n");
        s.push_str(&lines);
    }
    redact(&s, home().as_deref())
}

fn panic_time(p: &str) -> Option<u64> {
    p.lines().next()?.strip_prefix("time: ")?.trim().parse().ok()
}

fn tail(path: &Path, n: usize) -> Option<String> {
    let t = std::fs::read_to_string(path).ok()?;
    let lines: Vec<&str> = t.lines().collect();
    let from = lines.len().saturating_sub(n);
    let s = lines[from..].join("\n");
    (!s.is_empty()).then_some(s + "\n")
}

fn home() -> Option<String> {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok()
}

/// Writes the home folder (in either slash style) as `~`.
fn redact(text: &str, home: Option<&str>) -> String {
    let Some(h) = home.map(|h| h.trim_end_matches(['/', '\\'])) else {
        return text.to_string();
    };
    if h.len() < 4 {
        return text.to_string();
    }
    text.replace(h, "~")
        .replace(&h.replace('\\', "/"), "~")
        .replace(&h.replace('/', "\\"), "~")
}

/// Deletes all but the newest `keep` reports.
fn prune(dir: &Path, keep: usize) {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("crash-") && n.ends_with(".txt"))
        })
        .collect();
    v.sort();
    let drop_n = v.len().saturating_sub(keep);
    for p in v.into_iter().take(drop_n) {
        let _ = std::fs::remove_file(p);
    }
}

// ------------------------------------------------------------- the issue

fn percent_encode(s: &str) -> String {
    let mut o = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// The GitHub new-issue address, prefilled with the start of the report.
fn issue_url(report: &str) -> String {
    let title = report
        .lines()
        .find_map(|l| l.strip_prefix("message: "))
        .map_or("Crash".to_string(), |m| {
            format!("Crash: {}", m.chars().take(80).collect::<String>())
        });
    let excerpt: String = report.chars().take(ISSUE_EXCERPT).collect();
    let body = format!(
        "**What I was doing:**\n\n\n**Crash report** (the start of it; the whole report is in the \
         text box below if I pasted it):\n\n```\n{excerpt}\n```\n"
    );
    format!(
        "{ISSUES}?labels=bug&title={}&body={}",
        percent_encode(&title),
        percent_encode(&body)
    )
}

// -------------------------------------------------------------- the window

/// The window offering the report. Nothing is sent unless a button is
/// pressed, and then only to the browser, as a new GitHub issue the user
/// still has to submit.
pub fn window(ctx: &egui::Context, st: &mut State) {
    let Some(p) = st.crash_report.clone() else {
        return;
    };
    let mut close = false;
    crate::ui::popup(
        ctx,
        egui::Id::new(("af2-popup", "crash_report", 1)),
        tr("AudiForm 2 closed unexpectedly"),
    )
    .id(egui::Id::new("af2-crash-report"))
    .collapsible(false)
    .default_width(560.0)
    .show(ctx, |ui| {
        ui.label(tr(
            "The last time AudiForm 2 ran, it did not close properly. A report of what it knew \
             was saved. Nothing has been sent anywhere, and nothing will be unless you choose to.",
        ));
        ui.label(tr(
            "The report holds the version, your system, what went wrong and the end of the audio \
             log. It holds no audio, no session and no file names from your sessions.",
        ));
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .show(ui, |ui| {
                ui.label(RichText::new(p.text.as_str()).monospace().size(11.0));
            });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(tr("Copy Report"))
                .on_hover_text(tr("Put the whole report on the clipboard"))
                .clicked()
            {
                ctx.copy_text(p.text.clone());
            }
            if ui
                .button(tr("Report on GitHub..."))
                .on_hover_text(tr(
                    "Open a new GitHub issue with the start of the report filled in, and copy \
                     the whole report so you can paste it there. You still press Submit.",
                ))
                .clicked()
            {
                ctx.copy_text(p.text.clone());
                ctx.open_url(egui::OpenUrl::new_tab(issue_url(&p.text)));
            }
            if ui.button(tr("Show File")).clicked() {
                crate::sessions::reveal(&p.path);
            }
            if ui.button(tr("Dismiss")).clicked() {
                close = true;
            }
        });
    });
    if close {
        st.crash_report = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("af2-crash-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn home_folder_becomes_a_tilde() {
        let t = "at /home/ann/proj/x.rs and C:\\Users\\ann\\proj, C:/Users/ann/y";
        assert_eq!(
            redact(t, Some("/home/ann")),
            "at ~/proj/x.rs and C:\\Users\\ann\\proj, C:/Users/ann/y"
        );
        assert_eq!(
            redact(t, Some("C:\\Users\\ann")),
            "at /home/ann/proj/x.rs and ~\\proj, ~/y"
        );
        // A bare root is never replaced.
        assert_eq!(redact(t, Some("/")), t);
        assert_eq!(redact(t, None), t);
    }

    #[test]
    fn a_lock_nobody_holds_is_a_crashed_run_and_a_held_one_is_not() {
        let d = temp("stale");
        // A run that died: a lock file with nobody holding it.
        std::fs::write(d.join("running-1.lock"), "1700000000").unwrap();
        // A run still alive: held.
        let alive = d.join("running-2.lock");
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&alive)
            .unwrap();
        f.try_lock().unwrap();
        write!(f, "1700000500").unwrap();
        assert_eq!(stale_runs(&d), vec![1_700_000_000]);
        assert!(!d.join("running-1.lock").exists());
        assert!(alive.exists());
        // Found once only.
        assert!(stale_runs(&d).is_empty());
        drop(f);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_report_uses_the_panic_of_that_run_only() {
        let d = temp("report");
        std::fs::write(
            d.join(PANIC_FILE),
            "time: 1700000100\nthread: main\nmessage: boom\nat: a.rs:1\nbacktrace:\nx\n",
        )
        .unwrap();
        let mine = build_report(&d, 1_700_000_000, None, "AudiForm 2 test\n");
        assert!(mine.contains("message: boom"));
        // A run that began after the panic did not record it.
        let later = build_report(&d, 1_700_000_200, None, "AudiForm 2 test\n");
        assert!(!later.contains("boom"));
        assert!(later.contains("No panic was recorded"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_audio_log_ends_the_report() {
        let d = temp("log");
        let log = d.join("audio.log");
        let lines: Vec<String> = (0..100).map(|i| format!("{i} line")).collect();
        std::fs::write(&log, lines.join("\n")).unwrap();
        let r = build_report(&d, 0, Some(&log), "");
        assert!(r.contains("99 line"));
        assert!(r.contains("60 line"));
        assert!(!r.contains("59 line"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn only_the_newest_reports_are_kept() {
        let d = temp("prune");
        for i in 0..14 {
            std::fs::write(d.join(format!("crash-{:010}.txt", 1_700_000_000 + i)), "x").unwrap();
        }
        std::fs::write(d.join("other.txt"), "x").unwrap();
        prune(&d, 10);
        let n = std::fs::read_dir(&d).unwrap().count();
        assert_eq!(n, 11);
        assert!(!d.join("crash-1700000000.txt").exists());
        assert!(d.join("crash-1700000013.txt").exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_issue_address_is_encoded_and_short() {
        let report = format!("x\nmessage: it's \"bad\" & worse\n{}", "y".repeat(5000));
        let u = issue_url(&report);
        assert!(u.starts_with(ISSUES));
        assert!(!u.contains(' ') && !u.contains('"') && !u.contains('\n'));
        assert!(u.contains("title=Crash%3A%20it%27s"));
        assert!(u.len() < 6000, "{}", u.len());
    }
}
