// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Plug-in libraries on Linux: `dlopen` and `dlsym`, the counterpart of
//! `LoadLibraryExW` and `GetProcAddress` on Windows.

use std::ffi::{c_void, CStr, CString};
use std::path::Path;

/// A loaded shared library. Never closed, for the same reason a Windows
/// plug-in DLL is never freed (see [`super::module::Module`]).
#[derive(Clone, Copy)]
pub struct Lib(*mut c_void);

impl Lib {
    /// Loads the library at `path`, resolving every symbol now (so a
    /// missing dependency is reported here, not as a crash later) and
    /// keeping its symbols to itself (two plug-ins built on the same
    /// framework must not bind to each other's copies).
    pub fn open(path: &Path) -> Result<Lib, String> {
        use std::os::unix::ffi::OsStrExt;
        let c = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| "Its file name cannot be passed on.".to_string())?;
        // SAFETY: loading a library runs its initialisers; that is what a
        // host does, and it happens in a process of its own.
        let h = unsafe { libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if h.is_null() {
            return Err(format!("Its library could not be loaded: {}", last_error()));
        }
        Ok(Lib(h))
    }

    /// The address of exported symbol `name`, if it has one.
    pub fn sym(&self, name: &CStr) -> Option<*mut c_void> {
        // SAFETY: a plain lookup on a handle dlopen gave.
        let p = unsafe { libc::dlsym(self.0, name.as_ptr()) };
        (!p.is_null()).then_some(p)
    }

    /// The handle, as the VST3 module entry (`ModuleEntry`) takes it.
    pub fn handle(&self) -> *mut c_void {
        self.0
    }
}

fn last_error() -> String {
    // SAFETY: dlerror returns null or a C string valid until the next
    // dl call on this thread.
    unsafe {
        let e = libc::dlerror();
        if e.is_null() {
            "unknown error".into()
        } else {
            CStr::from_ptr(e).to_string_lossy().into_owned()
        }
    }
}
