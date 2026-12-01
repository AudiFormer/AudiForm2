// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Open, save and folder dialogs, and question boxes ([`ask`]). The same
//! calls as `rfd`'s; on a KDE Plasma desktop with `kdialog` installed they
//! are Plasma's own dialogs (the Dolphin file view, places and previews),
//! and everywhere else, or when `kdialog` cannot be run, they are `rfd`'s
//! (the desktop portal's file dialogs; zenity's GTK question boxes).

use std::path::{Path, PathBuf};

/// The main window, as the owner native dialogs are given.
struct Owner {
    #[cfg(windows)]
    hwnd: std::num::NonZeroIsize,
}

impl Owner {
    #[cfg(windows)]
    fn main() -> Option<Owner> {
        std::num::NonZeroIsize::new(crate::app_icon::main_hwnd()).map(|hwnd| Owner { hwnd })
    }

    #[cfg(not(windows))]
    fn main() -> Option<Owner> {
        None
    }
}

impl raw_window_handle::HasWindowHandle for Owner {
    fn window_handle(
        &self,
    ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        #[cfg(windows)]
        {
            let h = raw_window_handle::Win32WindowHandle::new(self.hwnd);
            // SAFETY: the main window outlives every dialog it owns (they
            // are modal and return before the app goes on).
            Ok(unsafe {
                raw_window_handle::WindowHandle::borrow_raw(raw_window_handle::RawWindowHandle::Win32(h))
            })
        }
        #[cfg(not(windows))]
        Err(raw_window_handle::HandleError::NotSupported)
    }
}

impl raw_window_handle::HasDisplayHandle for Owner {
    fn display_handle(
        &self,
    ) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        #[cfg(windows)]
        {
            Ok(raw_window_handle::DisplayHandle::windows())
        }
        #[cfg(not(windows))]
        Err(raw_window_handle::HandleError::NotSupported)
    }
}

#[derive(Default, Clone)]
pub struct FileDialog {
    filters: Vec<(String, Vec<String>)>,
    directory: Option<PathBuf>,
    file_name: Option<String>,
    title: Option<String>,
}

impl FileDialog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_filter(mut self, name: impl Into<String>, extensions: &[impl ToString]) -> Self {
        self.filters.push((
            name.into(),
            extensions.iter().map(|e| e.to_string()).collect(),
        ));
        self
    }

    pub fn set_directory<P: AsRef<Path>>(mut self, path: P) -> Self {
        let p = path.as_ref();
        if !p.as_os_str().is_empty() {
            self.directory = Some(p.to_path_buf());
        }
        self
    }

    pub fn set_file_name(mut self, name: impl Into<String>) -> Self {
        self.file_name = Some(name.into());
        self
    }

    pub fn set_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn pick_file(self) -> Option<PathBuf> {
        match self.kde(Kind::Open) {
            Some(r) => r.into_iter().next(),
            None => self.rfd().pick_file(),
        }
    }

    pub fn pick_files(self) -> Option<Vec<PathBuf>> {
        match self.kde(Kind::OpenMany) {
            Some(r) => (!r.is_empty()).then_some(r),
            None => self.rfd().pick_files(),
        }
    }

    pub fn pick_folder(self) -> Option<PathBuf> {
        match self.kde(Kind::Folder) {
            Some(r) => r.into_iter().next(),
            None => self.rfd().pick_folder(),
        }
    }

    pub fn save_file(self) -> Option<PathBuf> {
        match self.kde(Kind::Save) {
            Some(r) => r.into_iter().next().map(|p| self.with_extension(p)),
            None => self.rfd().save_file(),
        }
    }

    fn rfd(&self) -> rfd::FileDialog {
        let mut d = rfd::FileDialog::new();
        // Owned by the main window: the dialog stays in front of it, and
        // the app can't sit frozen behind a dialog hidden under it.
        if let Some(p) = Owner::main() {
            d = d.set_parent(&p);
        }
        for (name, exts) in &self.filters {
            d = d.add_filter(name, exts);
        }
        if let Some(p) = &self.directory {
            d = d.set_directory(p);
        }
        if let Some(n) = &self.file_name {
            d = d.set_file_name(n);
        }
        if let Some(t) = &self.title {
            d = d.set_title(t);
        }
        d
    }

    /// A saved name with no extension gets the first filter's, as the
    /// other dialogs do.
    fn with_extension(&self, p: PathBuf) -> PathBuf {
        if p.extension().is_some() {
            return p;
        }
        match self.filters.first().and_then(|(_, e)| e.first()) {
            Some(ext) if ext != "*" => p.with_extension(ext),
            _ => p,
        }
    }

    /// Plasma's dialog through `kdialog`: Some(paths) when it ran (empty
    /// when cancelled), None when this is not Plasma or it would not run.
    fn kde(&self, kind: Kind) -> Option<Vec<PathBuf>> {
        if !use_kdialog() {
            return None;
        }
        let args = self.kdialog_args(kind);
        let out = std::process::Command::new("kdialog")
            .args(&args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        // 1 is Cancel; anything else odd (a crash, a missing display)
        // falls back to the other dialog.
        match out.status.code() {
            Some(0) => Some(
                String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(PathBuf::from)
                    .collect(),
            ),
            Some(1) => Some(Vec::new()),
            _ => None,
        }
    }

    fn kdialog_args(&self, kind: Kind) -> Vec<String> {
        let mut a = Vec::new();
        if let Some(t) = &self.title {
            a.push("--title".into());
            a.push(t.clone());
        }
        // The starting place: the folder, with the suggested name in it.
        let dir = self
            .directory
            .clone()
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        let start = match (&kind, &self.file_name) {
            (Kind::Save | Kind::Open, Some(n)) => dir.join(n),
            _ => dir,
        };
        match kind {
            Kind::Open => a.push("--getopenfilename".into()),
            Kind::OpenMany => {
                a.push("--getopenfilename".into());
                a.push("--multiple".into());
                a.push("--separate-output".into());
            }
            Kind::Save => a.push("--getsavefilename".into()),
            Kind::Folder => a.push("--getexistingdirectory".into()),
        }
        a.push(start.to_string_lossy().into_owned());
        if !matches!(kind, Kind::Folder) {
            if let Some(f) = self.kdialog_filter() {
                a.push(f);
            }
        }
        a
    }

    /// Filters as KDE writes them: `*.wav *.flac|Audio files`, one per
    /// line.
    fn kdialog_filter(&self) -> Option<String> {
        if self.filters.is_empty() {
            return None;
        }
        let lines: Vec<String> = self
            .filters
            .iter()
            .map(|(name, exts)| {
                let pats: Vec<String> = exts
                    .iter()
                    .map(|e| {
                        if e == "*" {
                            "*".to_string()
                        } else {
                            format!("*.{e}")
                        }
                    })
                    .collect();
                format!("{}|{}", pats.join(" "), name.replace('|', "/"))
            })
            .collect();
        Some(lines.join("\n"))
    }
}

/// A question's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Yes,
    No,
    Cancel,
}

/// A question box: Plasma's own (`kdialog`) on a Plasma desktop, as the
/// file dialogs are, else `rfd`'s (zenity, GTK, elsewhere on Linux).
/// `labels` names the Yes, No (and Cancel) buttons in Plasma's; `cancel`
/// adds the third button; `warning` shows the warning sign.
pub fn ask(title: &str, text: &str, labels: &[&str], cancel: bool, warning: bool) -> Reply {
    // Unattended runs (tests, screenshots): `AF2_AUTO_REPLY=yes|no|cancel`
    // answers every question without showing it.
    if let Ok(v) = std::env::var("AF2_AUTO_REPLY") {
        return match v.to_ascii_lowercase().as_str() {
            "yes" => Reply::Yes,
            "cancel" if cancel => Reply::Cancel,
            _ => Reply::No,
        };
    }
    if let Some(r) = kde_ask(title, text, labels, cancel, warning) {
        return r;
    }
    let mut m = rfd::MessageDialog::new();
    if let Some(p) = Owner::main() {
        m = m.set_parent(&p);
    }
    let r = m
        .set_title(title)
        .set_description(text)
        .set_level(if warning {
            rfd::MessageLevel::Warning
        } else {
            rfd::MessageLevel::Info
        })
        .set_buttons(if cancel {
            rfd::MessageButtons::YesNoCancel
        } else {
            rfd::MessageButtons::YesNo
        })
        .show();
    match r {
        rfd::MessageDialogResult::Yes => Reply::Yes,
        rfd::MessageDialogResult::No => Reply::No,
        _ if cancel => Reply::Cancel,
        _ => Reply::No,
    }
}

fn kde_ask(title: &str, text: &str, labels: &[&str], cancel: bool, warning: bool) -> Option<Reply> {
    if !use_kdialog() {
        return None;
    }
    let out = std::process::Command::new("kdialog")
        .args(kde_ask_args(title, text, labels, cancel, warning))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok()?;
    // 0 Yes, 1 No, 2 Cancel (or the window closed); anything else, such as
    // a crash or no display, falls back to the other dialog.
    match out.code() {
        Some(0) => Some(Reply::Yes),
        Some(1) => Some(Reply::No),
        Some(2) => Some(if cancel { Reply::Cancel } else { Reply::No }),
        _ => None,
    }
}

fn kde_ask_args(
    title: &str,
    text: &str,
    labels: &[&str],
    cancel: bool,
    warning: bool,
) -> Vec<String> {
    let kind = match (warning, cancel) {
        (true, true) => "--warningyesnocancel",
        (true, false) => "--warningyesno",
        (false, true) => "--yesnocancel",
        (false, false) => "--yesno",
    };
    let mut a = vec![
        "--title".to_string(),
        title.to_string(),
        kind.to_string(),
        text.to_string(),
    ];
    for (flag, l) in ["--yes-label", "--no-label", "--cancel-label"]
        .iter()
        .zip(labels)
    {
        a.push(flag.to_string());
        a.push(l.to_string());
    }
    a
}

#[derive(Clone, Copy)]
enum Kind {
    Open,
    OpenMany,
    Save,
    Folder,
}

/// On a Plasma desktop with `kdialog` on the PATH. `AF2_FILE_DIALOG=rfd`
/// turns it off; `=kdialog` asks for it on any desktop.
fn use_kdialog() -> bool {
    if !cfg!(all(unix, not(target_os = "macos"))) {
        return false;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let want = std::env::var("AF2_FILE_DIALOG").unwrap_or_default();
        if want.eq_ignore_ascii_case("rfd") {
            return false;
        }
        let plasma = want.eq_ignore_ascii_case("kdialog") || is_plasma();
        plasma && on_path("kdialog")
    })
}

/// The desktop is KDE Plasma.
pub fn is_plasma() -> bool {
    let has = |var: &str| {
        std::env::var(var)
            .unwrap_or_default()
            .split(':')
            .any(|d| d.eq_ignore_ascii_case("kde"))
    };
    has("XDG_CURRENT_DESKTOP")
        || has("XDG_SESSION_DESKTOP")
        || std::env::var_os("KDE_FULL_SESSION").is_some()
}

/// A program by that name is on the PATH.
pub fn on_path(prog: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|d| d.join(prog).is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kdialog_gets_kde_filters_and_the_suggested_name() {
        let d = FileDialog::new()
            .add_filter("Audio", &["wav", "flac"])
            .add_filter("All files", &["*"])
            .set_directory("/home/me/Music")
            .set_file_name("Mix.wav")
            .set_title("Export");
        let a = d.kdialog_args(Kind::Save);
        assert_eq!(a[0], "--title");
        assert_eq!(a[1], "Export");
        assert_eq!(a[2], "--getsavefilename");
        assert!(a[3].ends_with("Mix.wav"), "{}", a[3]);
        assert_eq!(a[4], "*.wav *.flac|Audio\n*|All files");
        let f = FileDialog::new()
            .set_directory("/tmp")
            .kdialog_args(Kind::Folder);
        assert_eq!(f, vec!["--getexistingdirectory".to_string(), "/tmp".into()]);
    }

    #[test]
    fn kdialog_questions_get_their_buttons() {
        assert_eq!(
            kde_ask_args(
                "AudiForm 2",
                "Save changes?",
                &["Save", "Don't Save", "Cancel"],
                true,
                true
            ),
            [
                "--title",
                "AudiForm 2",
                "--warningyesnocancel",
                "Save changes?",
                "--yes-label",
                "Save",
                "--no-label",
                "Don't Save",
                "--cancel-label",
                "Cancel",
            ]
        );
        assert_eq!(
            kde_ask_args("T", "Q", &[], false, false),
            ["--title", "T", "--yesno", "Q"]
        );
    }

    #[test]
    fn a_saved_name_without_an_extension_gets_the_filters() {
        let d = FileDialog::new().add_filter("Session", &["audfrm"]);
        assert_eq!(
            d.with_extension(PathBuf::from("/x/Song")),
            PathBuf::from("/x/Song.audfrm")
        );
        assert_eq!(
            d.with_extension(PathBuf::from("/x/Song.sesx")),
            PathBuf::from("/x/Song.sesx")
        );
    }
}
