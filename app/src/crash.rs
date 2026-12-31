// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Crash reports and feedback. When AudiForm 2 goes down, what went wrong
//! is written to `<data>/crash/crash-<process>.txt`; the next start shows
//! it and offers to send it. Help > Report a Problem opens the same window
//! without a crash. Nothing is ever sent by itself: Send opens a GitHub
//! issue in the browser, filled in, for the person to post.
//!
//! Two kinds are caught: a panic that ends the app (on the main thread, or
//! one that cannot unwind), and on Windows a fault (a bad memory access,
//! say in an audio driver loaded into the app). A fault is written without
//! taking memory, whose bookkeeping may be what broke. Closing in the
//! ordinary way deletes the file, so a panic that was survived is not
//! reported. Not caught: being ended from outside (Task Manager, a power
//! cut) and the few faults Windows ends a program for at once.
//!
//! What a report holds: version, system, graphics, audio device, the last
//! commands by name, where it stopped. File paths and the account's name
//! are taken out before it is shown.
//!
//! `AF2_TEST_CRASH=panic|fault` goes down on purpose three seconds in.

use std::collections::VecDeque;
use std::fmt::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use egui::RichText;

use crate::i18n::tr;
use crate::state::{data_dir, State};
use crate::theme::c;

const NEW_ISSUE: &str = "https://github.com/AudiFormer/AudiForm2/issues/new";
/// The longest address sent to the browser (GitHub refuses about 8 KB).
const LONGEST: usize = 6000;
/// The last commands kept.
const ACTIONS: usize = 12;

struct Info {
    gpu: String,
    audio: String,
    actions: VecDeque<String>,
    /// The last panic's report, for one that ends in "cannot unwind".
    panic: String,
}

static INFO: Mutex<Info> = Mutex::new(Info {
    gpu: String::new(),
    audio: String::new(),
    actions: VecDeque::new(),
    panic: String::new(),
});
/// Version and system: known at the start.
static SYSTEM: OnceLock<String> = OnceLock::new();
static MAIN: OnceLock<std::thread::ThreadId> = OnceLock::new();

fn dir() -> PathBuf {
    data_dir().join("crash")
}

fn own_file() -> PathBuf {
    dir().join(format!("crash-{}.txt", std::process::id()))
}

/// Notes something the user did, by its English name (never a file's).
pub fn did(what: &str) {
    if let Ok(mut i) = INFO.lock() {
        if i.actions.len() >= ACTIONS {
            i.actions.pop_front();
        }
        i.actions.push_back(what.to_string());
    }
}

/// Notes what draws the window.
pub fn graphics(what: String) {
    if let Ok(mut i) = INFO.lock() {
        i.gpu = what;
    }
}

fn system() -> &'static str {
    SYSTEM.get_or_init(|| {
        format!(
            "AudiForm 2 {}{}, {}\nSystem: {}, {} threads",
            env!("CARGO_PKG_VERSION"),
            if af2_engine::ASIO_BUILT { " (ASIO)" } else { "" },
            std::env::consts::ARCH,
            os_name(),
            std::thread::available_parallelism().map_or(0, |n| n.get()),
        )
    })
}

#[cfg(windows)]
fn os_name() -> String {
    let k = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
    let get = |n: &str| k.as_ref().ok().and_then(|k| k.get_value::<String, _>(n).ok()).unwrap_or_default();
    let build = get("CurrentBuild");
    let mut name = get("ProductName");
    // (Windows 11 still calls itself 10 there.)
    if build.parse::<u32>().is_ok_and(|b| b >= 22_000) {
        name = name.replace("Windows 10", "Windows 11");
    }
    format!("{name} {} (build {build})", get("DisplayVersion"))
}

#[cfg(not(windows))]
fn os_name() -> String {
    std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string())))
        .unwrap_or_else(|| std::env::consts::OS.into())
}

/// The report, first what went wrong and where. Takes no memory itself.
fn write_report(w: &mut dyn Write, what: std::fmt::Arguments, place: std::fmt::Arguments, info: Option<&Info>) {
    let thread = std::thread::current();
    let _ = writeln!(w, "{what}\nAt: {place}\nThread: {}", thread.name().unwrap_or("unnamed"));
    let _ = writeln!(w, "{}", SYSTEM.get().map_or("", String::as_str));
    if let Some(i) = info {
        let _ = writeln!(w, "Graphics: {}\nAudio: {}\nLast steps:", i.gpu, i.audio);
        for a in &i.actions {
            let _ = writeln!(w, "  {a}");
        }
    }
    let _ = writeln!(w, "Stack:");
    stack(w);
}

#[cfg(not(windows))]
fn stack(w: &mut dyn Write) {
    let _ = writeln!(w, "{}", std::backtrace::Backtrace::force_capture());
}

/// Return addresses as module+offset; `scripts/crash_lookup.py` names those
/// in AudiForm 2 itself from the build's .map file.
#[cfg(windows)]
fn stack(w: &mut dyn Write) {
    use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
    let mut at = [std::ptr::null_mut(); 40];
    // SAFETY: room for as many addresses as are asked for.
    let n = unsafe { RtlCaptureStackBackTrace(1, at.len() as u32, at.as_mut_ptr(), std::ptr::null_mut()) };
    for a in &at[..n as usize] {
        let _ = writeln!(w, "  {}", Address(*a));
    }
}

/// Shown as the module it lies in and how far in.
#[cfg(windows)]
struct Address(*const std::ffi::c_void);

#[cfg(windows)]
impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        use windows_sys::Win32::System::Diagnostics::Debug::RtlPcToFileHeader;
        use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
        let mut base = std::ptr::null_mut();
        let mut name = [0u16; 512];
        // SAFETY: both only read the loader's own lists and fill what they
        // are given.
        let n = unsafe {
            RtlPcToFileHeader(self.0, &mut base);
            if base.is_null() {
                return write!(f, "{:p}", self.0);
            }
            GetModuleFileNameW(base, name.as_mut_ptr(), name.len() as u32) as usize
        };
        let from = name[..n].iter().rposition(|c| *c == u16::from(b'\\')).map_or(0, |k| k + 1);
        for ch in char::decode_utf16(name[from..n].iter().copied()) {
            f.write_char(ch.unwrap_or('?'))?;
        }
        write!(f, "+{:#x}", self.0 as usize - base as usize)
    }
}

/// Starts watching. Called once, first thing, on the main thread.
pub fn install() {
    let _ = MAIN.set(std::thread::current().id());
    let _ = system();
    let _ = std::fs::create_dir_all(dir());
    let file = own_file();
    let _ = std::fs::remove_file(&file);
    #[cfg(windows)]
    fault::install(&file);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        let msg = p.payload_as_str().unwrap_or("unknown panic");
        let place = p.location().map_or(String::new(), |l| format!("{}:{}", source(l.file()), l.line()));
        // The second panic of a pair, which ends the app: the first says why.
        let ends = msg.starts_with("panic in a ");
        let main = MAIN.get() == Some(&std::thread::current().id());
        if let Ok(mut i) = INFO.try_lock() {
            if !(ends && !i.panic.is_empty()) {
                let mut t = String::new();
                write_report(&mut t, format_args!("Panic: {msg}"), format_args!("{place}"), Some(&i));
                i.panic = t;
            }
            if main || ends {
                let _ = std::fs::write(&file, &i.panic);
            }
        }
        if !main {
            did(&format!("(a background job failed at {place})"));
        }
        before(p);
    }));
}

/// The app closed in the ordinary way: nothing to report.
pub fn closed() {
    let _ = std::fs::remove_file(own_file());
}

/// A source file without the folders of the machine that built it.
fn source(file: &str) -> String {
    let f = file.replace('\\', "/");
    match f.split_once("/registry/src/") {
        // (Then the index's own folder.)
        Some((_, rest)) => rest.split_once('/').map_or(rest, |r| r.1).to_string(),
        None => f,
    }
}

#[cfg(windows)]
mod fault {
    use super::*;
    use std::cell::UnsafeCell;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, WriteFile, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL};
    use windows_sys::Win32::System::Diagnostics::Debug::{SetUnhandledExceptionFilter, EXCEPTION_POINTERS};
    use windows_sys::Win32::System::Threading::SetThreadStackGuarantee;

    /// Room for the report, set aside while all is well.
    struct Page {
        b: [u8; 16 * 1024],
        n: usize,
    }
    impl Write for Page {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            let k = s.len().min(self.b.len() - self.n);
            self.b[self.n..self.n + k].copy_from_slice(&s.as_bytes()[..k]);
            self.n += k;
            Ok(())
        }
    }
    struct Held(UnsafeCell<Page>);
    // SAFETY: only the one thread that sets TAKEN touches it.
    unsafe impl Sync for Held {}
    static PAGE: Held = Held(UnsafeCell::new(Page { b: [0; 16 * 1024], n: 0 }));
    static TAKEN: AtomicBool = AtomicBool::new(false);
    static FILE: OnceLock<Vec<u16>> = OnceLock::new();

    pub fn install(file: &std::path::Path) {
        let _ = FILE.set(file.as_os_str().encode_wide().chain([0]).collect());
        // SAFETY: `caught` is a plain function that lives as long as the app.
        unsafe {
            // Some stack kept back, to report a stack overflow with.
            let mut keep = 64 * 1024;
            SetThreadStackGuarantee(&mut keep);
            SetUnhandledExceptionFilter(Some(caught));
        }
    }

    fn name(code: u32) -> &'static str {
        match code {
            0xC000_0005 => "Access violation",
            0xC000_00FD => "Stack overflow",
            0xC000_001D => "Illegal instruction",
            0xC000_0094 => "Integer division by zero",
            0xC000_0006 => "A file in use could not be read",
            0xC000_0374 => "Heap corruption",
            0xE06D_7363 => "Uncaught C++ exception",
            _ => "Fault",
        }
    }

    unsafe extern "system" fn caught(e: *const EXCEPTION_POINTERS) -> i32 {
        if !TAKEN.swap(true, Ordering::SeqCst) {
            // SAFETY: Windows hands over a live record; the page is this
            // thread's alone (TAKEN); the file name ends in a zero.
            unsafe {
                let page = &mut *PAGE.0.get();
                if let Some(r) = e.as_ref().and_then(|e| e.ExceptionRecord.as_ref()) {
                    let code = r.ExceptionCode as u32;
                    let info = INFO.try_lock();
                    write_report(
                        page,
                        format_args!("{} ({code:#010x})", name(code)),
                        format_args!("{}", Address(r.ExceptionAddress)),
                        info.as_ref().ok().map(|i| &**i),
                    );
                }
                if let Some(f) = FILE.get() {
                    let h = CreateFileW(f.as_ptr(), GENERIC_WRITE, 0, std::ptr::null(), CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, std::ptr::null_mut());
                    if h != INVALID_HANDLE_VALUE {
                        let mut done = 0;
                        WriteFile(h, page.b.as_ptr(), page.n as u32, &mut done, std::ptr::null_mut());
                        CloseHandle(h);
                    }
                }
            }
        }
        // On to Windows' own handling, as before.
        0
    }
}

/// Goes down on purpose (`AF2_TEST_CRASH`), to try all this for real.
pub fn test_crash(ctx: &egui::Context) {
    static KIND: OnceLock<Option<String>> = OnceLock::new();
    let Some(kind) = KIND.get_or_init(|| std::env::var("AF2_TEST_CRASH").ok()) else {
        return;
    };
    ctx.request_repaint();
    if crate::STARTED.get().is_none_or(|t| t.elapsed().as_secs_f32() < 3.0) {
        return;
    }
    if kind == "fault" {
        // SAFETY: none; that is the point.
        unsafe { std::ptr::null_mut::<u32>().wrapping_add(4).write_volatile(1) };
    }
    panic!("a test crash, opening \"C:\\Users\\someone\\My Song.wav\"");
}

// ------------------------------------------------------- the report window

/// Takes file paths and the account's name out of a report.
fn scrub(text: &str, home: Option<&str>) -> String {
    let user = home.and_then(|h| h.rsplit(['\\', '/']).next()).filter(|u| u.len() > 2);
    let mut out = String::new();
    for line in text.lines() {
        let mut rest = line;
        while let Some(at) = path_start(rest) {
            out.push_str(&rest[..at]);
            out.push_str("<file>");
            // To the closing quote, or the line's end: names have spaces.
            let tail = &rest[at..];
            rest = tail.find(['"', '\'', '`']).map_or("", |k| &tail[k..]);
        }
        out.push_str(rest);
        out.push('\n');
    }
    match user {
        Some(u) => replace_any_case(&out, u, "<user>"),
        None => out,
    }
}

/// Where a full path begins: a drive (`C:\`), a share or a home folder.
fn path_start(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let drive = (0..b.len().saturating_sub(2)).find(|&i| {
        b[i].is_ascii_alphabetic()
            && b[i + 1] == b':'
            && matches!(b[i + 2], b'\\' | b'/')
            && (i == 0 || !b[i - 1].is_ascii_alphanumeric())
    });
    ["\\\\", "/home/", "/Users/", "/media/", "/mnt/", "/run/", "/tmp/", "file://"]
        .iter()
        .filter_map(|p| s.find(p))
        .chain(drive)
        .min()
}

fn replace_any_case(s: &str, what: &str, with: &str) -> String {
    let (low, w) = (s.to_ascii_lowercase(), what.to_ascii_lowercase());
    let mut out = String::new();
    let mut from = 0;
    while let Some(k) = low[from..].find(&w) {
        out.push_str(&s[from..from + k]);
        out.push_str(with);
        from += k + w.len();
    }
    out + &s[from..]
}

fn encode(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            o.push(b as char);
        } else {
            let _ = write!(o, "%{b:02X}");
        }
    }
    o
}

/// The Report a Problem window.
#[derive(Default)]
pub struct Window {
    open: bool,
    /// The files of a crash being reported (empty: feedback).
    files: Vec<PathBuf>,
    idea: bool,
    said: String,
    /// Send the report or computer details along.
    include: bool,
    /// Those, to read and change.
    details: String,
}

impl Window {
    /// Help > Report a Problem.
    pub fn feedback(&mut self) {
        if self.open {
            return;
        }
        let (gpu, audio) = INFO.lock().map_or_else(|_| Default::default(), |i| (i.gpu.clone(), i.audio.clone()));
        *self = Window {
            open: true,
            include: true,
            details: scrub(&format!("{}\nGraphics: {gpu}\nAudio: {audio}", system()), home().as_deref()),
            ..Default::default()
        };
    }

    /// At the start: the report of a crash, if the last run left one.
    pub fn after_crash(&mut self) {
        if std::env::var_os("AF2_SCREENSHOT").is_none() {
            self.take_from(&dir());
        }
    }

    fn take_from(&mut self, dir: &std::path::Path) {
        let mut found: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .collect();
        found.sort();
        let Some(text) = found.last().and_then(|(_, f)| std::fs::read(f).ok()) else {
            return;
        };
        *self = Window {
            open: true,
            files: found.into_iter().map(|f| f.1).collect(),
            include: true,
            details: scrub(&String::from_utf8_lossy(&text), home().as_deref()),
            ..Default::default()
        };
    }

    fn crashed(&self) -> bool {
        !self.files.is_empty()
    }

    fn title(&self) -> String {
        let first = |s: &str, n: usize| -> String { s.lines().next().unwrap_or("").chars().take(n).collect() };
        if self.crashed() && self.include {
            let at = self.details.lines().find_map(|l| l.strip_prefix("At: ")).unwrap_or("");
            format!("Crash: {} at {}", first(&self.details, 90), first(at, 70))
        } else if self.crashed() {
            "Crash".into()
        } else {
            format!("{}: {}", if self.idea { "Idea" } else { "Problem" }, first(self.said.trim(), 80))
        }
    }

    /// The issue's text, with at most so many characters of what was said
    /// and of the details.
    fn body(&self, said: usize, most: usize) -> String {
        let mut b = String::new();
        if !self.said.trim().is_empty() {
            let head = if self.crashed() { "**What I was doing**\n\n" } else { "" };
            let part: String = self.said.trim().chars().take(said).collect();
            let _ = write!(b, "{head}{part}\n\n");
        }
        let d = self.details.trim().replace("```", "'''");
        if self.include && !d.is_empty() {
            let part: String = d.chars().take(most).collect();
            let more = if part.len() < d.len() { "\n(cut short)" } else { "" };
            let _ = write!(b, "```\n{part}{more}\n```\n");
        }
        b
    }

    /// The filled-in issue's address, the details cut to what fits.
    fn address(&self) -> String {
        let head = format!("{NEW_ISSUE}?title={}&body=", encode(&self.title()));
        let (mut said, mut most) = (self.said.chars().count(), self.details.chars().count());
        loop {
            let u = format!("{head}{}", encode(&self.body(said, most)));
            if u.len() <= LONGEST {
                return u;
            }
            // The details give way first. (The clipboard has it all.)
            if most > 0 {
                most = most * 4 / 5;
            } else {
                said = said * 4 / 5;
            }
        }
    }

    /// Done with it, sent or not: a crash is asked about once.
    fn close(&mut self) {
        for f in &self.files {
            let _ = std::fs::remove_file(f);
        }
        *self = Window::default();
    }
}

fn home() -> Option<String> {
    let h = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    Some(h.to_string_lossy().trim_end_matches(['\\', '/']).to_string())
}

/// Once a second: what plays, for a report.
fn note_audio(ctx: &egui::Context, st: &State) {
    let id = egui::Id::new("crash-audio-at");
    let now = ctx.input(|i| i.time);
    if ctx.data(|d| d.get_temp::<f64>(id)).is_some_and(|t| now - t < 1.0) {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(id, now));
    let a = match (&st.engine, &st.engine_error) {
        (Some(e), _) => format!("{} ({}), {} Hz, {} channels, buffer {}", e.device, e.driver, e.rate, e.channels, e.buffer.map_or("driver's own".to_string(), |n| n.to_string())),
        (None, Some(e)) => format!("none open: {e}"),
        _ => "none open".into(),
    };
    if let Ok(mut i) = INFO.lock() {
        i.audio = a;
    }
}

pub fn show(ctx: &egui::Context, st: &mut State) {
    note_audio(ctx, st);
    if !st.report.open {
        return;
    }
    let mut w = std::mem::take(&mut st.report);
    let th = st.theme.clone();
    let crashed = w.crashed();
    let title = if crashed { tr("AudiForm 2 Closed Unexpectedly") } else { tr("Report a Problem") };
    let (mut open, mut send, mut dont) = (true, false, false);
    crate::ui::popup(ctx, egui::Id::new(("af2-popup", "crash", 0)), RichText::new(title).strong())
        .id(egui::Id::new("af2-report"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.set_width(480.0);
            let dim = |ui: &mut egui::Ui, t: &str| {
                ui.label(RichText::new(t).size(11.0).color(c(th.text_dim)));
            };
            if crashed {
                ui.label(tr("Sorry about that. Sending this report helps get it fixed. What were you doing when it happened?"));
            } else {
                ui.horizontal(|ui| {
                    ui.radio_value(&mut w.idea, false, tr("Something went wrong"));
                    ui.radio_value(&mut w.idea, true, tr("I have an idea"));
                });
            }
            ui.add(
                egui::TextEdit::multiline(&mut w.said)
                    .id_salt("report-said")
                    .desired_rows(5)
                    .desired_width(f32::INFINITY)
                    .hint_text(if crashed {
                        tr("Optional: the last thing you clicked, the kind of file, whether it happens again")
                    } else if w.idea {
                        tr("What would you like AudiForm 2 to do?")
                    } else {
                        tr("What did you do, what did you expect, and what happened?")
                    }),
            );
            ui.add_space(4.0);
            ui.checkbox(
                &mut w.include,
                if crashed { tr("Include this crash report") } else { tr("Include these details about this computer") },
            );
            if w.include {
                egui::ScrollArea::vertical().id_salt("report-details").max_height(170.0).show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut w.details)
                            .id_salt("report-text")
                            .code_editor()
                            .font(egui::FontId::monospace(11.0))
                            .desired_rows(4)
                            .desired_width(f32::INFINITY),
                    );
                });
                dim(ui, tr("This is all of it: no audio, and file paths and your account name are taken out. You can change or delete any of it."));
            }
            ui.add_space(4.0);
            dim(ui, tr("Send opens AudiForm 2's GitHub page in your browser with this filled in. It is posted only when you press Create there. It needs a free GitHub account, and anyone can read it."));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ready = crashed || !w.said.trim().is_empty();
                let b = egui::Button::new(RichText::new(tr("Send...")).strong().color(th.on_accent())).fill(c(th.accent));
                send = ui.add_enabled(ready, b).clicked();
                if ui
                    .add_enabled(ready, egui::Button::new(tr("Copy")))
                    .on_hover_text(tr("Copies it all as text, to send some other way"))
                    .clicked()
                {
                    ui.ctx().copy_text(format!("{}\n\n{}", w.title(), w.body(usize::MAX, usize::MAX)));
                    st.toast(tr("Report copied"));
                }
                dont = ui.button(if crashed { tr("Don't Send") } else { tr("Cancel") }).clicked();
            });
        });
    if send {
        ctx.copy_text(w.body(usize::MAX, usize::MAX));
        ctx.open_url(egui::OpenUrl::new_tab(w.address()));
        st.toast(tr("Finish the report in your browser. If anything is missing there, paste: a full copy is on the clipboard."));
    }
    if send || dont || !open {
        w.close();
    }
    st.report = w;
}

/// The window over a crash (or none), for pictures.
#[cfg(test)]
pub fn for_picture(crash: bool) -> Window {
    let details = "Access violation (0xc0000005)\nAt: exampleasio.dll+0x1a2b4\nThread: main\nAudiForm 2 2.6.2 (ASIO), x86_64\nSystem: Windows 11 Pro 23H2 (build 22631), 16 threads\nGraphics: Example graphics card, Vulkan\nAudio: Example ASIO (ASIO), 48000 Hz, 2 channels, buffer 256\nLast steps:\n  Open...\n  Play / Stop\n  Effect af.channel_mixer\nStack:\n  exampleasio.dll+0x1a2b4\n  audiform2.exe+0x52f10";
    let mut w = Window { open: true, include: true, details: details.into(), ..Default::default() };
    if crash {
        w.files.push("none".into());
    } else {
        w.details = details.lines().skip(3).take(4).collect::<Vec<_>>().join("\n");
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_the_account_name_are_taken_out() {
        let t = "Panic: could not open \"C:\\Users\\Pat\\Music\\My Song.wav\": gone\nAt: app/src/ui.rs:12\nAudio: Pat's Headphones\nB:\\x y z\nread /home/pat/a b.wav";
        let s = scrub(t, Some("C:\\Users\\Pat"));
        assert_eq!(s, "Panic: could not open \"<file>\": gone\nAt: app/src/ui.rs:12\nAudio: <user>'s Headphones\n<file>\nread <file>\n");
        // A web address or a module's offset is no path.
        let keep = "https://example.org/a\naudiform2.exe+0x12\n";
        assert_eq!(scrub(keep, None), keep);
        assert_eq!(source("C:\\Users\\Pat\\.cargo\\registry\\src\\index.crates.io-1\\egui-0.29\\src\\ui.rs"), "egui-0.29/src/ui.rs");
    }

    #[test]
    fn a_left_report_is_shown_once_and_names_the_crash() {
        let d = std::env::temp_dir().join(format!("af2-crash-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let mut w = Window::default();
        w.take_from(&d);
        assert!(!w.open, "nothing left, nothing asked");
        std::fs::write(d.join("crash-1.txt"), "Access violation (0xc0000005)\nAt: x.dll+0x10\nThread: main\n").unwrap();
        w.take_from(&d);
        assert!(w.open && w.crashed());
        assert_eq!(w.title(), "Crash: Access violation (0xc0000005) at x.dll+0x10");
        w.close();
        assert!(!w.open && std::fs::read_dir(&d).unwrap().next().is_none(), "asked once");
        let _ = std::fs::remove_dir(&d);
    }

    #[test]
    fn the_address_fits_and_is_whole() {
        let mut w = for_picture(true);
        w.said = "It broke & stopped #1".into();
        let u = w.address();
        assert!(u.starts_with(NEW_ISSUE) && u.contains("%26") && u.contains("%231") && !u.contains(' '));
        w.details = "frame é\n".repeat(2000);
        let u = w.address();
        assert!(u.len() <= LONGEST && u.contains("cut%20short"));
        w.said = "é".repeat(5000);
        let u = w.address();
        assert!(u.len() <= LONGEST);
        assert!(w.body(usize::MAX, usize::MAX).contains(&w.said), "the clipboard has it all");
        // Nothing the person left out goes along.
        w.include = false;
        assert!(!w.body(usize::MAX, usize::MAX).contains("frame") && w.title() == "Crash");
    }

    #[test]
    fn a_report_says_what_where_and_the_last_steps() {
        let i = Info {
            gpu: "card".into(),
            audio: "device".into(),
            actions: ["Open...".to_string(), "Undo".to_string()].into(),
            panic: String::new(),
        };
        let mut t = String::new();
        write_report(&mut t, format_args!("Panic: x"), format_args!("a.rs:1"), Some(&i));
        assert!(t.starts_with("Panic: x\nAt: a.rs:1\nThread: "), "{t}");
        assert!(t.contains("Graphics: card\nAudio: device\nLast steps:\n  Open...\n  Undo\nStack:\n"), "{t}");
        assert!(t.split("Stack:\n").nth(1).unwrap().lines().count() > 3, "{t}");
    }
}
