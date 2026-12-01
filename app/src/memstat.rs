// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The process's memory, for benchmarks and `AF2_MEMLOG=1` (prints it
//! every two seconds with what is loaded).

/// This process's private memory in MB (Windows; 0 elsewhere).
pub fn private_mb() -> f64 {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct Counters {
            cb: u32,
            faults: u32,
            peak_ws: usize,
            ws: usize,
            a: usize,
            b: usize,
            c: usize,
            d: usize,
            pagefile: usize,
            peak_pagefile: usize,
            private: usize,
        }
        extern "system" {
            fn GetCurrentProcess() -> isize;
            fn K32GetProcessMemoryInfo(p: isize, c: *mut Counters, cb: u32) -> i32;
        }
        let mut c = Counters {
            cb: std::mem::size_of::<Counters>() as u32,
            ..Default::default()
        };
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
        return c.private as f64 / 1048576.0;
    }
    #[allow(unreachable_code)]
    0.0
}

/// The machine's physical memory in MB (None when it cannot be read).
pub fn total_mb() -> Option<f64> {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct Status {
            len: u32,
            load: u32,
            total_phys: u64,
            avail_phys: u64,
            total_page: u64,
            avail_page: u64,
            total_virt: u64,
            avail_virt: u64,
            avail_ext: u64,
        }
        extern "system" {
            fn GlobalMemoryStatusEx(s: *mut Status) -> i32;
        }
        let mut s = Status {
            len: std::mem::size_of::<Status>() as u32,
            load: 0,
            total_phys: 0,
            avail_phys: 0,
            total_page: 0,
            avail_page: 0,
            total_virt: 0,
            avail_virt: 0,
            avail_ext: 0,
        };
        let ok = unsafe { GlobalMemoryStatusEx(&mut s) } != 0;
        return (ok && s.total_phys > 0).then(|| s.total_phys as f64 / 1048576.0);
    }
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        let line = text.lines().find(|l| l.starts_with("MemTotal:"))?;
        let kb: f64 = line.split_whitespace().nth(1)?.parse().ok()?;
        return Some(kb / 1024.0);
    }
    #[allow(unreachable_code)]
    None
}

/// Bytes one file's undo history may hold before its oldest steps go: a
/// quarter of the machine's memory, at least 1 GB (2 GB when it cannot be
/// told). The newest step is always kept.
pub fn undo_budget() -> usize {
    static B: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *B.get_or_init(|| {
        let mb = total_mb().map_or(2048.0, |t| (t / 4.0).max(1024.0));
        (mb * 1048576.0) as usize
    })
}
