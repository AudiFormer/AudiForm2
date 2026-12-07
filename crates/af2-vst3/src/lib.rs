// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! VST3, VST 2 and CLAP plug-in hosting for AudiForm 2.
//!
//! Plug-ins never run inside the app. Each runs in a host process (the
//! app's own executable started again with `--plugin-host`), by default
//! one process per maker, so a plug-in that crashes or hangs takes down
//! only its process: the app hears the pipe close and plays on without
//! it. Bundles are read by scan processes (`--plugin-scan <bundle>`).
//!
//! - [`protocol`]: frames and messages between the app and a host.
//! - [`host`]: the code that runs inside host and scan processes.
//! - [`client`]: the app's side of a host process.
//! - [`registry`]: the scanned plug-ins (`plugins.json`) and the scanner.
//! - [`live`]: plug-ins as effects in a chain, without ever blocking the
//!   audio thread, and the pool of running plug-ins.

pub mod clap;
pub mod client;
pub mod elf;
pub mod host;
pub mod live;
pub mod presets;
pub mod protocol;
pub mod registry;
pub mod stable;
pub mod vst2;

pub use live::{build_instrument, build_live, manager, Manager, PIPELINE_DEFAULT};
pub use registry::{Found, Registry};

/// The effect id prefix of a plug-in slot: `vst3:<32 hex class id>`.
pub const PREFIX: &str = "vst3:";

pub fn is_plugin(effect: &str) -> bool {
    effect.starts_with(PREFIX)
}

/// The class id of a plug-in slot's effect id.
pub fn cid_of(effect: &str) -> Option<&str> {
    effect.strip_prefix(PREFIX)
}

/// Ties a host or scan process to the app: they share one Windows job set
/// to kill everything in it when its last handle closes, which is when the
/// app exits, however it exits. Copy protection in some plug-ins can keep a
/// host from ever ending on its own; this ends it anyway. On Linux the
/// child ties itself instead, from `--parent` (see `watch_parent`).
pub fn bind_to_app(child: &std::process::Child) {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use std::sync::OnceLock;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        static JOB: OnceLock<usize> = OnceLock::new();
        let job = *JOB.get_or_init(|| unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return 0;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            // The handle stays open for the app's life on purpose.
            h as usize
        });
        if job != 0 {
            unsafe {
                AssignProcessToJobObject(
                    job as windows_sys::Win32::Foundation::HANDLE,
                    child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE,
                );
            }
        }
    }
    #[cfg(not(windows))]
    let _ = child;
}

/// Puts the calling thread at audio priority (the Windows multimedia
/// scheduler's "Pro Audio" class, and the highest thread priority), so a
/// busy desktop does not make a plug-in late: a late plug-in plays dry for
/// that moment, which is heard as a stutter. On Linux: real-time
/// scheduling where the user may have it (the `audio` group, rtkit
/// limits), otherwise unchanged.
pub fn audio_priority() {
    #[cfg(target_os = "linux")]
    unsafe {
        // Below the sound server's own threads (PipeWire and JACK use 88
        // and up), above everything ordinary.
        let param = libc::sched_param { sched_priority: 70 };
        libc::pthread_setschedparam(libc::pthread_self(), libc::SCHED_FIFO, &param);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            AvSetMmThreadCharacteristicsW, GetCurrentThread, SetThreadPriority,
            THREAD_PRIORITY_HIGHEST,
        };
        let name: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
        let mut task = 0u32;
        unsafe {
            AvSetMmThreadCharacteristicsW(name.as_ptr(), &mut task);
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        }
    }
}

/// Raises the whole plug-in host process above normal, so its message
/// loop and plug-in threads keep up while the app draws. (On Linux a
/// lower nice value needs a permission most users lack; it is tried, and
/// threads started after inherit it.)
pub fn host_process_priority() {
    #[cfg(target_os = "linux")]
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, -5);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS,
        };
        unsafe {
            SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS);
        }
    }
}

/// Ends a host or scan process now with `code`, without running loaded
/// plug-in DLLs' shutdown code (a stuck plug-in can hang a normal exit
/// forever, leaving the process behind after the app has gone).
pub fn exit_now(code: i32) -> ! {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        TerminateProcess(GetCurrentProcess(), code as u32);
    }
    // Linux: no exit handlers or library destructors either. (Nothing is
    // flushed: what the scanner and host print is flushed as it goes, and
    // a thread stuck writing to a full pipe could hold stdout forever.)
    #[cfg(target_os = "linux")]
    unsafe {
        libc::_exit(code)
    }
    #[cfg(not(target_os = "linux"))]
    std::process::exit(code)
}

/// Exits this process as soon as process `pid` is gone.
fn watch_parent(pid: u32) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, OpenProcess, TerminateProcess, WaitForSingleObject, INFINITE,
            PROCESS_SYNCHRONIZE,
        };
        // SAFETY: plain Win32 calls on a handle this thread owns.
        let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if h.is_null() {
            // Already gone.
            unsafe { TerminateProcess(GetCurrentProcess(), 0) };
        }
        let h = h as usize;
        let _ = std::thread::Builder::new()
            .name("parent-watch".into())
            .spawn(move || {
                let h = h as windows_sys::Win32::Foundation::HANDLE;
                unsafe {
                    WaitForSingleObject(h, INFINITE);
                    CloseHandle(h);
                    // Ends at once: a normal exit runs every plug-in DLL's
                    // shutdown code, which a stuck plug-in can hang.
                    TerminateProcess(GetCurrentProcess(), 0);
                }
            });
    }
    // Linux: a pidfd for the parent, waited on by a thread; where the
    // kernel has none (before 5.3), the parent's id is checked every
    // quarter second instead. An exit of the thread that started us does
    // not count (unlike PR_SET_PDEATHSIG, which fires when that thread
    // ends, and the app starts hosts from short-lived threads).
    #[cfg(target_os = "linux")]
    {
        // SAFETY: plain system calls on values this function owns.
        let gone = move || unsafe { libc::kill(pid as libc::pid_t, 0) } != 0;
        // Our own parent: once it is gone we are handed to another.
        let own = unsafe { libc::getppid() } as u32 == pid;
        if !own && gone() {
            exit_now(0);
        }
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) } as i32;
        let _ = std::thread::Builder::new()
            .name("parent-watch".into())
            .spawn(move || {
                if fd >= 0 {
                    let mut p = libc::pollfd {
                        fd,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    loop {
                        let n = unsafe { libc::poll(&mut p, 1, -1) };
                        if n > 0 {
                            // Readable: the process has ended.
                            exit_now(0);
                        }
                        let e = std::io::Error::last_os_error().raw_os_error();
                        if n < 0 && e != Some(libc::EINTR) {
                            break;
                        }
                    }
                }
                loop {
                    let ended = if own {
                        (unsafe { libc::getppid() }) as u32 != pid
                    } else {
                        gone()
                    };
                    if ended {
                        exit_now(0);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
            });
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = pid;
}

/// Runs a host or scan process when the command line asks for one, and
/// returns its exit code; None for a normal start of the app.
pub fn main_with_args(args: &[String]) -> Option<i32> {
    // A host or scan process never outlives the app that started it, even
    // when a plug-in has it stuck and it never reads its pipe again.
    if let Some(pid) = args
        .iter()
        .position(|a| a == "--parent")
        .and_then(|k| args.get(k + 1))
        .and_then(|p| p.parse::<u32>().ok())
    {
        watch_parent(pid);
    }
    if matches!(
        args.get(1).map(String::as_str),
        Some("--plugin-host") | Some("--plugin-scan")
    ) {
        // Any panic ends a host at once too: unwinding out of main runs a
        // normal exit, and copy-protection code in some plug-ins (seen with
        // CodeMeter) sleeps forever in its shutdown, leaving the process
        // behind.
        std::panic::set_hook(Box::new(|_| exit_now(101)));
    }
    match args.get(1).map(String::as_str) {
        Some("--plugin-host") => {
            host::init_com();
            Some(host::serve::serve())
        }
        Some("--plugin-scan") => {
            host::init_com();
            let path = args.get(2).map_or("", String::as_str);
            Some(host::scan::scan(std::path::Path::new(path)))
        }
        _ => None,
    }
}
