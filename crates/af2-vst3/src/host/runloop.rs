// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The run loop a VST3 plug-in on Linux asks its host for
//! (`Steinberg::Linux::IRunLoop`): it hands over file descriptors to watch
//! and timers to fire, since there is no system message loop to post to.
//! Both are serviced from the host process's main loop
//! ([`super::editor::pump_messages`]), on the main thread, which is where
//! the plug-in expects to be called.
//!
//! The plug-in windows to come (X11) add their own connection's file
//! descriptor here too; without windows, plug-ins use it for timers.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use vst3::Steinberg::Linux::{
    FileDescriptor, IEventHandler, IEventHandlerTrait, ITimerHandler, ITimerHandlerTrait,
    TimerInterval,
};
use vst3::Steinberg::{kInvalidArgument, kResultFalse, kResultOk, tresult};
use vst3::{ComPtr, ComRef};

use super::com::Sendable;

struct Watch {
    handler: Sendable<ComPtr<IEventHandler>>,
    fd: FileDescriptor,
}

struct Timer {
    handler: Sendable<ComPtr<ITimerHandler>>,
    every: Duration,
    next: Instant,
}

struct Loop {
    watches: Vec<Watch>,
    timers: Vec<Timer>,
}

static LOOP: Mutex<Loop> = Mutex::new(Loop {
    watches: Vec::new(),
    timers: Vec::new(),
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
        handler: Sendable(h.to_com_ptr()),
        fd,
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
            .partition(|w| w.handler.as_ptr() == h);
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

/// Calls the handlers whose file descriptors have something to read and
/// the timers that are due. Never waits.
pub fn service() {
    // Copies (with their own references) taken under the lock and called
    // after: a handler may register or unregister from inside its call.
    let (fds, handlers): (Vec<FileDescriptor>, Vec<ComPtr<IEventHandler>>) = {
        let l = lock();
        l.watches
            .iter()
            .map(|w| (w.fd, (*w.handler).clone()))
            .unzip()
    };
    if !fds.is_empty() {
        let mut polls: Vec<libc::pollfd> = fds
            .iter()
            .map(|&fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        // SAFETY: a plain poll on our own array, not waiting.
        let n = unsafe { libc::poll(polls.as_mut_ptr(), polls.len() as libc::nfds_t, 0) };
        if n > 0 {
            for (p, h) in polls.iter().zip(&handlers) {
                if p.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                    unsafe { h.onFDIsSet(p.fd) };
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

/// How many handlers and timers are registered (for tests).
pub fn counts() -> (usize, usize) {
    let l = lock();
    (l.watches.len(), l.timers.len())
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

    #[test]
    fn timers_and_file_descriptors_are_serviced_then_let_go() {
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
}
