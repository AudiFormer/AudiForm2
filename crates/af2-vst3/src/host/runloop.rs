// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The run loop a VST3 plug-in on Linux asks its host for
//! (`Steinberg::Linux::IRunLoop`): it hands over file descriptors to watch
//! and timers to fire, since there is no system message loop to post to.
//! Both are serviced from the host process's main loop
//! ([`super::editor::pump_messages`]), on the main thread, which is where
//! the plug-in expects to be called.
//!
//! CLAP plug-ins' file descriptors (`clap.posix-fd-support`) are kept
//! here too, so the main loop sleeps on all of them at once
//! ([`super::editor::recv`]), with the plug-in windows' X11 connection.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use vst3::Steinberg::Linux::{
    FileDescriptor, IEventHandler, IEventHandlerTrait, ITimerHandler, ITimerHandlerTrait,
    TimerInterval,
};
use vst3::Steinberg::{kInvalidArgument, kResultFalse, kResultOk, tresult};
use vst3::{ComPtr, ComRef};

use super::com::Sendable;

/// Who hears that a file descriptor is ready.
enum Handler {
    Vst3(Sendable<ComPtr<IEventHandler>>),
    /// A CLAP plug-in: `call(key, fd, flags)` with the CLAP flags that
    /// came true (read 1, write 2, error 4); `key` tells the plug-ins
    /// apart.
    Callback {
        key: usize,
        call: unsafe fn(usize, FileDescriptor, u32),
    },
}

struct Watch {
    handler: Handler,
    fd: FileDescriptor,
    /// `poll` events wanted.
    events: libc::c_short,
}

impl Watch {
    fn is_vst3(&self, h: *mut IEventHandler) -> bool {
        matches!(&self.handler, Handler::Vst3(x) if x.as_ptr() == h)
    }

    fn is_callback(&self, k: usize) -> bool {
        matches!(self.handler, Handler::Callback { key, .. } if key == k)
    }
}

struct Timer {
    handler: Sendable<ComPtr<ITimerHandler>>,
    every: Duration,
    next: Instant,
}

struct Loop {
    watches: Vec<Watch>,
    timers: Vec<Timer>,
    /// The earliest time something outside this loop wants the main loop
    /// awake (a CLAP plug-in's next timer), see [`wake_by`].
    wake_by: Option<Instant>,
}

static LOOP: Mutex<Loop> = Mutex::new(Loop {
    watches: Vec::new(),
    timers: Vec::new(),
    wake_by: None,
});

/// Timers shorter than this fire at this rate (the main loop wakes about
/// every 10 to 15 ms while plug-ins run).
const SHORTEST: Duration = Duration::from_millis(5);

fn lock() -> std::sync::MutexGuard<'static, Loop> {
    LOOP.lock().unwrap_or_else(|e| e.into_inner())
}

pub unsafe fn register_event_handler(h: *mut IEventHandler, fd: FileDescriptor) -> tresult {
    let Some(h) = ComRef::from_raw(h) else {
        return kInvalidArgument;
    };
    if fd < 0 {
        return kInvalidArgument;
    }
    lock().watches.push(Watch {
        handler: Handler::Vst3(Sendable(h.to_com_ptr())),
        fd,
        events: libc::POLLIN,
    });
    kResultOk
}

pub unsafe fn unregister_event_handler(h: *mut IEventHandler) -> tresult {
    if h.is_null() {
        return kInvalidArgument;
    }
    let gone = {
        let mut l = lock();
        let (gone, kept) = std::mem::take(&mut l.watches)
            .into_iter()
            .partition(|w| w.is_vst3(h));
        l.watches = kept;
        gone
    };
    // Released outside the lock: a release can run the plug-in's code.
    let found = !gone.is_empty();
    drop(gone);
    if found {
        kResultOk
    } else {
        kResultFalse
    }
}

pub unsafe fn register_timer(h: *mut ITimerHandler, ms: TimerInterval) -> tresult {
    let Some(h) = ComRef::from_raw(h) else {
        return kInvalidArgument;
    };
    let every = Duration::from_millis(ms).max(SHORTEST);
    lock().timers.push(Timer {
        handler: Sendable(h.to_com_ptr()),
        every,
        next: Instant::now() + every,
    });
    kResultOk
}

pub unsafe fn unregister_timer(h: *mut ITimerHandler) -> tresult {
    if h.is_null() {
        return kInvalidArgument;
    }
    let gone = {
        let mut l = lock();
        let (gone, kept) = std::mem::take(&mut l.timers)
            .into_iter()
            .partition(|t| t.handler.as_ptr() == h);
        l.timers = kept;
        gone
    };
    let found = !gone.is_empty();
    drop(gone);
    if found {
        kResultOk
    } else {
        kResultFalse
    }
}

/// CLAP `posix-fd-support` flags as `poll` events.
fn poll_events(flags: u32) -> libc::c_short {
    let mut e = 0;
    if flags & 1 != 0 {
        e |= libc::POLLIN;
    }
    if flags & 2 != 0 {
        e |= libc::POLLOUT;
    }
    // Errors and hang-ups are always reported.
    e
}

/// A CLAP plug-in (told apart by `key`) wants `call` told when `fd` is
/// ready as `flags` (CLAP's read 1, write 2, error 4) asks. False when it
/// gave that descriptor already.
pub fn watch_callback(
    key: usize,
    fd: FileDescriptor,
    flags: u32,
    call: unsafe fn(usize, FileDescriptor, u32),
) -> bool {
    let mut l = lock();
    if fd < 0 || l.watches.iter().any(|w| w.is_callback(key) && w.fd == fd) {
        return false;
    }
    l.watches.push(Watch {
        handler: Handler::Callback { key, call },
        fd,
        events: poll_events(flags),
    });
    true
}

/// New flags for a descriptor [`watch_callback`] was given.
pub fn modify_callback(key: usize, fd: FileDescriptor, flags: u32) -> bool {
    let mut l = lock();
    match l
        .watches
        .iter_mut()
        .find(|w| w.is_callback(key) && w.fd == fd)
    {
        Some(w) => {
            w.events = poll_events(flags);
            true
        }
        None => false,
    }
}

pub fn unwatch_callback(key: usize, fd: FileDescriptor) -> bool {
    let mut l = lock();
    let before = l.watches.len();
    l.watches.retain(|w| !(w.is_callback(key) && w.fd == fd));
    l.watches.len() != before
}

/// Drops every descriptor of `key` (the plug-in is going).
pub fn forget(key: usize) {
    lock().watches.retain(|w| !w.is_callback(key));
}

/// The descriptors to sleep on, as `poll` entries.
pub fn poll_list() -> Vec<libc::pollfd> {
    lock()
        .watches
        .iter()
        .map(|w| libc::pollfd {
            fd: w.fd,
            events: w.events,
            revents: 0,
        })
        .collect()
}

/// When the main loop must be awake next for a timer: this loop's own,
/// or one asked for with [`wake_by`] since the last call (which it
/// clears).
pub fn next_due() -> Option<Instant> {
    let mut l = lock();
    let own = l.timers.iter().map(|t| t.next).min();
    match (own, l.wake_by.take()) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Asks the main loop to be awake by `t` (a CLAP plug-in's next timer).
pub fn wake_by(t: Instant) {
    let mut l = lock();
    l.wake_by = Some(l.wake_by.map_or(t, |w| w.min(t)));
}

enum Ready {
    Vst3(ComPtr<IEventHandler>),
    Callback(usize, unsafe fn(usize, FileDescriptor, u32)),
}

/// Calls the handlers whose file descriptors are ready and the timers
/// that are due. Never waits.
pub fn service() {
    // Copies (with their own references) taken under the lock and called
    // after: a handler may register or unregister from inside its call.
    let (mut polls, handlers): (Vec<libc::pollfd>, Vec<Ready>) = {
        let l = lock();
        l.watches
            .iter()
            .map(|w| {
                let p = libc::pollfd {
                    fd: w.fd,
                    events: w.events,
                    revents: 0,
                };
                let r = match &w.handler {
                    Handler::Vst3(h) => Ready::Vst3((**h).clone()),
                    Handler::Callback { key, call } => Ready::Callback(*key, *call),
                };
                (p, r)
            })
            .unzip()
    };
    if !polls.is_empty() {
        // SAFETY: a plain poll on our own array, not waiting.
        let n = unsafe { libc::poll(polls.as_mut_ptr(), polls.len() as libc::nfds_t, 0) };
        if n > 0 {
            // A descriptor closed without being given back would wake the
            // main loop at once forever: it is dropped.
            let closed: Vec<FileDescriptor> = polls
                .iter()
                .filter(|p| p.revents & libc::POLLNVAL != 0)
                .map(|p| p.fd)
                .collect();
            if !closed.is_empty() {
                let gone: Vec<Watch> = {
                    let mut l = lock();
                    let (gone, kept) = std::mem::take(&mut l.watches)
                        .into_iter()
                        .partition(|w| closed.contains(&w.fd));
                    l.watches = kept;
                    gone
                };
                // Released outside the lock, as in the unregistering.
                drop(gone);
            }
            for (p, h) in polls.iter().zip(&handlers) {
                if p.revents == 0 || p.revents & libc::POLLNVAL != 0 {
                    continue;
                }
                match *h {
                    Ready::Vst3(ref h) => {
                        if p.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                            unsafe { h.onFDIsSet(p.fd) };
                        }
                    }
                    Ready::Callback(key, call) => {
                        // Still wanted: an earlier call may have let it go.
                        let still = lock()
                            .watches
                            .iter()
                            .any(|w| w.is_callback(key) && w.fd == p.fd);
                        if !still {
                            continue;
                        }
                        let mut flags = 0;
                        if p.revents & libc::POLLIN != 0 {
                            flags |= 1;
                        }
                        if p.revents & libc::POLLOUT != 0 {
                            flags |= 2;
                        }
                        if p.revents & (libc::POLLERR | libc::POLLHUP) != 0 {
                            flags |= 4;
                        }
                        unsafe { call(key, p.fd, flags) };
                    }
                }
            }
        }
    }
    drop(handlers);
    let now = Instant::now();
    let due: Vec<ComPtr<ITimerHandler>> = {
        let mut l = lock();
        l.timers
            .iter_mut()
            .filter(|t| t.next <= now)
            .map(|t| {
                // Late timers fire once, not once per period missed.
                t.next = (t.next + t.every).max(now);
                (*t.handler).clone()
            })
            .collect()
    };
    for t in &due {
        unsafe { t.onTimer() };
    }
}

/// How many VST3 handlers and timers are registered (for tests).
pub fn counts() -> (usize, usize) {
    let l = lock();
    let vst3 = l
        .watches
        .iter()
        .filter(|w| matches!(w.handler, Handler::Vst3(_)))
        .count();
    (vst3, l.timers.len())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use vst3::{Class, ComWrapper};

    use super::*;

    struct Ticks(Arc<AtomicUsize>);
    impl Class for Ticks {
        type Interfaces = (ITimerHandler, IEventHandler);
    }
    impl ITimerHandlerTrait for Ticks {
        unsafe fn onTimer(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    impl IEventHandlerTrait for Ticks {
        unsafe fn onFDIsSet(&self, _fd: FileDescriptor) {
            self.0.fetch_add(100, Ordering::SeqCst);
        }
    }

    /// The loop is one per process: its tests take turns.
    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn timers_and_file_descriptors_are_serviced_then_let_go() {
        let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let n = Arc::new(AtomicUsize::new(0));
        let obj = ComWrapper::new(Ticks(n.clone()));
        let timer = obj.to_com_ptr::<ITimerHandler>().unwrap();
        let events = obj.to_com_ptr::<IEventHandler>().unwrap();
        let mut fds = [0i32; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        unsafe {
            assert_eq!(register_timer(timer.as_ptr(), 1), kResultOk);
            assert_eq!(register_event_handler(events.as_ptr(), fds[0]), kResultOk);
        }
        assert_eq!(counts(), (1, 1));
        std::thread::sleep(SHORTEST * 2);
        service();
        assert_eq!(
            n.load(Ordering::SeqCst),
            1,
            "the timer fired; nothing to read"
        );
        assert_eq!(unsafe { libc::write(fds[1], b"x".as_ptr().cast(), 1) }, 1);
        std::thread::sleep(SHORTEST * 2);
        service();
        assert_eq!(n.load(Ordering::SeqCst), 102, "both fired");
        unsafe {
            assert_eq!(unregister_timer(timer.as_ptr()), kResultOk);
            assert_eq!(unregister_event_handler(events.as_ptr()), kResultOk);
            assert_eq!(unregister_timer(timer.as_ptr()), kResultFalse);
            libc::close(fds[0]);
            libc::close(fds[1]);
        }
        assert_eq!(counts(), (0, 0));
    }

    static CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe fn heard(key: usize, _fd: FileDescriptor, flags: u32) {
        CALLS.fetch_add(key * 10 + flags as usize, Ordering::SeqCst);
    }

    #[test]
    fn clap_descriptors_are_watched_modified_and_forgotten() {
        let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut fds = [0i32; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let key = 7;
        assert!(watch_callback(key, fds[0], 1, heard));
        assert!(!watch_callback(key, fds[0], 1, heard), "only once");
        assert!(poll_list().iter().any(|p| p.fd == fds[0]));
        service();
        assert_eq!(CALLS.load(Ordering::SeqCst), 0, "nothing to read yet");
        assert_eq!(unsafe { libc::write(fds[1], b"x".as_ptr().cast(), 1) }, 1);
        service();
        assert_eq!(CALLS.load(Ordering::SeqCst), 71, "told it can read");
        // Asked to hear of nothing but errors: quiet though readable.
        assert!(modify_callback(key, fds[0], 4));
        service();
        assert_eq!(CALLS.load(Ordering::SeqCst), 71);
        assert!(unwatch_callback(key, fds[0]));
        assert!(!unwatch_callback(key, fds[0]));
        assert!(watch_callback(key, fds[0], 1, heard));
        forget(key);
        assert!(!poll_list().iter().any(|p| p.fd == fds[0]));
        unsafe {
            libc::close(fds[0]);
            libc::close(fds[1]);
        }
        // A timer for later wakes the main loop by then.
        let t = Instant::now() + Duration::from_secs(5);
        wake_by(t);
        assert!(next_due().is_some_and(|d| d <= t));
    }
}
