// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Windows plug-ins on Linux, through Wine.
//!
//! Plug-ins already run outside the app, in a host process that talks to
//! it only through its stdin and stdout pipes. So on Linux the host can be
//! the Windows build of that process, `af2-plughost.exe`, started under
//! Wine: it loads Windows VST3, VST 2 and CLAP plug-ins (from a Wine
//! prefix, or straight off a dual-boot Windows drive), and the app speaks
//! to it exactly as it would on Windows. Only two things differ at the
//! boundary: bundle paths are handed over as Wine sees them (`Z:\...`),
//! and the host is not told the app's process id (a Linux id means
//! nothing to Windows calls; the host ends when its stdin closes).
//!
//! Found from, in order:
//! - Wine: `AF2_WINE`, else `wine` (or `wine64`) on `PATH`.
//! - The host: `AF2_WINE_PLUGIN_HOST`, else `af2-plughost.exe` next to
//!   the app, in `../lib/audiform2/` from it, or in
//!   `~/.local/share/Audiform2/` (the app's settings folder).
//!
//! The Wine prefix: `WINEPREFIX`, else (in the Flatpak, whose Wine is its
//! own) `~/.var/app/<id>/data/wine`, else Wine's default `~/.wine`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// The Windows host's file name.
pub const HOST_EXE: &str = "af2-plughost.exe";

/// Shown for a plug-in when no Wine host could be found.
pub const NEEDS_WINE: &str = "Windows plug-ins on Linux need Wine and af2-plughost.exe \
     (see docs/wine.md).";

/// Wine's program, when there is one.
pub fn wine_program() -> Option<PathBuf> {
    if cfg!(windows) {
        return None;
    }
    static WINE: OnceLock<Option<PathBuf>> = OnceLock::new();
    WINE.get_or_init(|| {
        if let Some(w) = std::env::var_os("AF2_WINE") {
            return Some(PathBuf::from(w));
        }
        ["wine", "wine64"].iter().find_map(|n| on_path(n))
    })
    .clone()
}

fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// The Windows plug-in host to run under Wine, when there is one.
pub fn host_program() -> Option<PathBuf> {
    if cfg!(windows) {
        return None;
    }
    static HOST: OnceLock<Option<PathBuf>> = OnceLock::new();
    HOST.get_or_init(|| {
        if let Some(h) = std::env::var_os("AF2_WINE_PLUGIN_HOST") {
            return Some(PathBuf::from(h));
        }
        let mut places = Vec::new();
        if let Some(dir) = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(Path::to_path_buf))
        {
            places.push(dir.join(HOST_EXE));
            places.push(dir.join("../lib/audiform2").join(HOST_EXE));
        }
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
        if let Some(d) = data {
            places.push(d.join("Audiform2").join(HOST_EXE));
        }
        places.into_iter().find(|p| p.is_file())
    })
    .clone()
}

/// Whether Windows plug-ins can run here: Wine and the host were found.
pub fn available() -> bool {
    wine_program().is_some() && host_program().is_some()
}

/// Whether `exe` is a Windows program that has to run under Wine.
pub fn is_wine_host(exe: &Path) -> bool {
    !cfg!(windows)
        && exe
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
}

/// The command that starts host or scan program `exe`: Wine running it
/// when it is a Windows program on Linux, `exe` itself otherwise.
pub fn command(exe: &Path) -> Command {
    if !is_wine_host(exe) {
        return Command::new(exe);
    }
    let wine = wine_program().unwrap_or_else(|| PathBuf::from("wine"));
    prepare_prefix(&wine);
    let mut cmd = Command::new(wine);
    cmd.arg(exe);
    quiet(&mut cmd);
    with_prefix(&mut cmd);
    cmd
}

/// Names the prefix when it is not Wine's own default.
fn with_prefix(cmd: &mut Command) {
    if std::env::var_os("WINEPREFIX").is_none() {
        if let Some(p) = prefix().filter(|p| Some(p) != home_prefix().as_ref()) {
            cmd.env("WINEPREFIX", p);
        }
    }
}

/// Wine's own messages off, unless the user asked for them.
fn quiet(cmd: &mut Command) {
    if std::env::var_os("WINEDEBUG").is_none() {
        cmd.env("WINEDEBUG", "-all");
    }
}

/// The system's own prefix, `~/.wine`.
fn home_prefix() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".wine"))
}

/// The prefix Wine will use: `WINEPREFIX`, else in a Flatpak one of the
/// app's own (its Wine is not the system's, and sharing `~/.wine` would
/// have each update the other's), else `~/.wine`.
fn prefix() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("WINEPREFIX") {
        return Some(PathBuf::from(p));
    }
    if std::env::var_os("FLATPAK_ID").is_some() {
        if let Some(d) = std::env::var_os("XDG_DATA_HOME") {
            return Some(PathBuf::from(d).join("wine"));
        }
    }
    home_prefix()
}

/// Sets up the Wine prefix once, before the first host starts: creating
/// one takes far longer than a host is given to say hello, and Wine would
/// otherwise stop to offer to install Mono and Gecko, which hosts never
/// need.
fn prepare_prefix(wine: &Path) {
    static DONE: OnceLock<()> = OnceLock::new();
    DONE.get_or_init(|| {
        if prefix().is_some_and(|p| p.join("system.reg").is_file()) {
            return;
        }
        let mut cmd = Command::new(wine);
        cmd.arg("wineboot")
            .arg("--init")
            .env("WINEDLLOVERRIDES", "mscoree,mshtml=")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        quiet(&mut cmd);
        with_prefix(&mut cmd);
        if let Ok(mut child) = cmd.spawn() {
            let start = std::time::Instant::now();
            while start.elapsed() < std::time::Duration::from_secs(300) {
                if !matches!(child.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let _ = child.kill();
        }
    });
}

/// `path` as Windows programs under Wine see it: Wine's `Z:` drive is the
/// Linux root, so `/run/media/me/Windows/x.vst3` is
/// `Z:\run\media\me\Windows\x.vst3`.
pub fn windows_path(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|d| d.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let s = abs.to_string_lossy();
    if s.starts_with('/') {
        format!("Z:{}", s.replace('/', "\\"))
    } else {
        s.into_owned()
    }
}

/// The Linux folders that are the root of a Windows `C:` drive: the Wine
/// prefix's `drive_c`, and every mounted Windows partition (NTFS, with a
/// `Program Files` folder), as on a dual-boot machine.
pub fn windows_roots() -> Vec<PathBuf> {
    let mut out = Vec::new();
    // The prefix in use, and the system's own (plug-ins installed there
    // run from it as they are).
    for p in [prefix(), home_prefix()].into_iter().flatten() {
        let c = p.join("drive_c");
        if c.is_dir() && !out.contains(&c) {
            out.push(c);
        }
    }
    if let Ok(mounts) = std::fs::read_to_string("/proc/mounts") {
        for m in ntfs_mounts(&mounts) {
            if m.join("Program Files").is_dir() && !out.contains(&m) {
                out.push(m);
            }
        }
    }
    out
}

/// The mount points of NTFS file systems in `/proc/mounts` text.
fn ntfs_mounts(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let (_dev, at, fs) = (f.next()?, f.next()?, f.next()?);
            matches!(fs, "ntfs" | "ntfs3" | "fuseblk" | "ntfs-3g")
                .then(|| PathBuf::from(unescape(at)))
        })
        .collect()
}

/// `/proc/mounts` writes a space as `\040` (and tab, newline, backslash
/// the same way).
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c))
        {
            let v = (b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0');
            out.push(v);
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn existing(dirs: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for d in dirs {
        if d.is_dir() && !out.contains(&d) {
            out.push(d);
        }
    }
    out
}

/// Per-user `AppData\Local\Programs\Common\<kind>` folders under a root.
fn user_folders(root: &Path, kind: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for users in ["Users", "users"] {
        if let Ok(rd) = std::fs::read_dir(root.join(users)) {
            for u in rd.flatten() {
                out.push(u.path().join("AppData/Local/Programs/Common").join(kind));
            }
        }
    }
    out
}

/// The standard Windows VST3 folders on every Windows root, when Windows
/// plug-ins can run here.
pub fn vst3_folders() -> Vec<PathBuf> {
    common_folders("VST3")
}

/// The standard Windows CLAP folders on every Windows root.
pub fn clap_folders() -> Vec<PathBuf> {
    common_folders("CLAP")
}

fn common_folders(kind: &str) -> Vec<PathBuf> {
    if !available() {
        return Vec::new();
    }
    existing(windows_roots().into_iter().flat_map(|r| {
        let mut v = vec![r.join("Program Files/Common Files").join(kind)];
        v.extend(user_folders(&r, kind));
        v
    }))
}

/// The usual Windows VST 2 folders on every Windows root.
pub fn vst2_folders() -> Vec<PathBuf> {
    if !available() {
        return Vec::new();
    }
    existing(windows_roots().into_iter().flat_map(|r| {
        let pf = r.join("Program Files");
        let common = pf.join("Common Files");
        [
            pf.join("VSTPlugins"),
            pf.join("Steinberg/VSTPlugins"),
            pf.join("Common Files/VST2"),
            common.join("VST2"),
            common.join("Steinberg/VST2"),
        ]
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_paths_go_through_the_z_drive() {
        assert_eq!(
            windows_path(Path::new(
                "/run/media/me/Windows/Program Files/VstPlugins/a.dll"
            )),
            r"Z:\run\media\me\Windows\Program Files\VstPlugins\a.dll"
        );
    }

    #[test]
    fn ntfs_mounts_are_read_with_their_spaces() {
        let t = "/dev/nvme0n1p2 / btrfs rw 0 0\n\
                 /dev/nvme0n1p3 /run/media/me/Windows ntfs3 rw 0 0\n\
                 /dev/sdb1 /mnt/Big\\040Drive fuseblk rw 0 0\n";
        assert_eq!(
            ntfs_mounts(t),
            vec![
                PathBuf::from("/run/media/me/Windows"),
                PathBuf::from("/mnt/Big Drive")
            ]
        );
    }

    #[test]
    fn only_exe_hosts_run_under_wine() {
        assert_eq!(
            is_wine_host(Path::new("/opt/af2-plughost.exe")),
            !cfg!(windows)
        );
        assert!(!is_wine_host(Path::new("/usr/bin/audiform2")));
    }
}
