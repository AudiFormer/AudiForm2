// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Save As for a session: file name, location (recent folders and
//! Browse), format, the session's sample rate, and whether markers go in;
//! OK writes it.
//!
//! This is where a session's way of keeping its audio is chosen: the
//! format starts at Settings' "New sessions save as" (or the session's own
//! way once it has a file), a line under it says what that format means,
//! and the session then keeps the format it was saved as.

use std::path::{Path, PathBuf};

use egui::RichText;

use crate::sessions::Storage;
use crate::state::State;
use crate::theme::c;

/// What the session is saved as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// The session's own file (it is then the session's file), its audio
    /// in the folder beside it.
    Audfrm,
    /// The session's own file, with all its audio inside.
    Pack,
    /// A copy for Audition; the session keeps its own file.
    Sesx,
    /// AudiForm 2's model, as plain JSON.
    Dump,
}

impl Format {
    const ALL: [Format; 4] = [Format::Audfrm, Format::Pack, Format::Sesx, Format::Dump];

    fn of(s: Storage) -> Format {
        match s {
            Storage::Folder => Format::Audfrm,
            Storage::OneFile => Format::Pack,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Format::Audfrm => "AudiForm Session, audio in its folder (*.audfrm)",
            Format::Pack => "AudiForm Session, everything in one file (*.audpack)",
            Format::Sesx => "Audition Session (*.sesx), a copy",
            Format::Dump => "AudiForm 2 model dump (*.af2)",
        }
    }

    fn ext(self) -> &'static str {
        match self {
            Format::Audfrm => "audfrm",
            Format::Pack => crate::sessions::pack::EXT,
            Format::Sesx => "sesx",
            Format::Dump => "af2",
        }
    }
}

/// The open dialog.
pub struct SessionSave {
    pub name: String,
    pub folder: PathBuf,
    pub format: Format,
    pub markers: bool,
    /// A file there already: asked before writing over it.
    confirm: bool,
}

/// How many folders the Location list keeps.
const RECENT: usize = 8;

/// The format Save As starts with: a saved session's own way, else what it
/// was set to in Session Properties, else Settings' "New sessions save as".
pub fn start_format(st: &State) -> Format {
    Format::of(st.storage())
}

/// The plain words under the Format row: where the audio goes, and who can
/// open it.
fn explain(f: Format, media_folder: &str) -> String {
    match f {
        Format::Audfrm => format!(
            "The audio sits in the {media_folder} folder beside the session file. Audiform 1 opens these sessions too."
        ),
        Format::Pack => {
            "Everything is inside this one file, easy to move or send. Audiform 1 can't open it."
                .into()
        }
        Format::Sesx => "Saves a copy for Audition; this session keeps its own file.".into(),
        Format::Dump => "AudiForm 2's own model as plain text, for checking a session.".into(),
    }
}

/// Opens Save As for the session in front.
pub fn open(st: &mut State) {
    let folder = st
        .session_path
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .or_else(|| st.prefs.session_folder.clone().filter(|f| f.is_dir()))
        .or_else(dirs_home)
        .unwrap_or_else(|| PathBuf::from("."));
    st.session_save = Some(SessionSave {
        name: af2_io::export::safe_file_name(&st.session.name),
        folder,
        format: start_format(st),
        markers: true,
        confirm: false,
    });
}

fn dirs_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// A long path cut in the middle.
fn short(p: &Path, max: usize) -> String {
    let s = p.display().to_string();
    let n = s.chars().count();
    if n <= max {
        return s;
    }
    let keep = max.saturating_sub(1) / 2;
    let head: String = s.chars().take(keep).collect();
    let tail: String = s.chars().skip(n - keep).collect();
    format!("{head}\u{2026}{tail}")
}

/// Draws the dialog while it is open.
pub fn show(ctx: &egui::Context, st: &mut State) {
    let Some(mut d) = st.session_save.take() else {
        return;
    };
    let th = st.theme.clone();
    let media = st.media_folder_name();
    let mut open = true;
    let mut ok = false;
    let mut cancel = false;
    let mut replace = false;
    let path = d
        .folder
        .join(format!("{}.{}", d.name.trim(), d.format.ext()));
    crate::ui::popup(ctx, egui::Id::new("af2-session-save"), "Save As")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            egui::Grid::new("session-save-grid")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label("File Name:");
                    ui.horizontal(|ui| {
                        let r =
                            ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(240.0));
                        if r.changed() {
                            d.confirm = false;
                        }
                        ui.label(
                            RichText::new(format!(".{}", d.format.ext())).color(c(th.text_dim)),
                        );
                    });
                    ui.end_row();
                    ui.label("Location:");
                    ui.horizontal(|ui| {
                        let mut list = vec![d.folder.clone()];
                        for f in &st.prefs.session_recent {
                            if !list.contains(f) {
                                list.push(f.clone());
                            }
                        }
                        egui::ComboBox::from_id_salt("session-save-folder")
                            .selected_text(short(&d.folder, 40))
                            .width(260.0)
                            .show_ui(ui, |ui| {
                                for f in list {
                                    let on = f == d.folder;
                                    if ui
                                        .selectable_label(on, short(&f, 60))
                                        .on_hover_text(f.display().to_string())
                                        .clicked()
                                    {
                                        d.folder = f;
                                        d.confirm = false;
                                    }
                                }
                            });
                        if ui.button("Browse...").clicked() {
                            if let Some(f) = crate::file_dialog::FileDialog::new()
                                .set_directory(&d.folder)
                                .pick_folder()
                            {
                                d.folder = f;
                                d.confirm = false;
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("Format:");
                    egui::ComboBox::from_id_salt("session-save-format")
                        .selected_text(d.format.label())
                        .width(260.0)
                        .show_ui(ui, |ui| {
                            for f in Format::ALL {
                                if ui.selectable_value(&mut d.format, f, f.label()).changed() {
                                    d.confirm = false;
                                }
                            }
                        });
                    ui.end_row();
                    // What the format means, in plain words.
                    ui.label("");
                    ui.vertical(|ui| {
                        ui.set_max_width(330.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(explain(d.format, &media))
                                    .small()
                                    .color(c(th.text_dim)),
                            )
                            .wrap(),
                        );
                    });
                    ui.end_row();
                    ui.label(RichText::new("Sample Type:").color(c(th.text_dim)));
                    let tracks = st.session.tracks.len();
                    ui.label(
                        RichText::new(format!(
                            "{} Hz, {} track{}",
                            st.session.rate,
                            tracks,
                            if tracks == 1 { "" } else { "s" }
                        ))
                        .color(c(th.text_dim)),
                    );
                    ui.end_row();
                });
            ui.add_space(4.0);
            ui.checkbox(&mut d.markers, "Include markers and other metadata");
            ui.add_space(8.0);
            if d.confirm {
                ui.label(
                    RichText::new(format!("{} already exists. Replace it?", short(&path, 60)))
                        .strong(),
                );
                ui.horizontal(|ui| {
                    replace = ui.button("Replace").clicked();
                    if ui.button("Cancel").clicked() {
                        d.confirm = false;
                    }
                });
            } else {
                ui.horizontal(|ui| {
                    // OK and Cancel at the right, under the fields.
                    ui.add_space(250.0);
                    let can = !d.name.trim().is_empty();
                    ok = ui
                        .add_enabled(can, crate::quit_flow::main_button(&th, "OK"))
                        .clicked();
                    cancel = ui
                        .add_sized([86.0, 26.0], egui::Button::new("Cancel"))
                        .clicked();
                });
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) && !d.name.trim().is_empty() {
                    ok = true;
                }
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                cancel = true;
            }
        });
    if !open || cancel {
        return;
    }
    if ok {
        if path.exists()
            && !st
                .session_path
                .as_deref()
                .is_some_and(|p| crate::sessions::same_path(p, &path))
        {
            d.confirm = true;
            st.session_save = Some(d);
            return;
        }
        replace = true;
    }
    if replace {
        save(st, &d, path);
        return;
    }
    st.session_save = Some(d);
}

/// Writes the session as asked, and remembers its folder.
fn save(st: &mut State, d: &SessionSave, path: PathBuf) {
    let folder = d.folder.clone();
    // Without markers: left out of the file, kept in the session.
    let kept = if d.markers {
        None
    } else {
        Some(std::mem::take(&mut st.session.markers))
    };
    match d.format {
        Format::Sesx => {
            crate::plugins::capture_all(st);
            match af2_interop::sesx_out::export(&st.session, &path) {
                Ok(report) => {
                    st.toast(format!(
                        "Saved a copy as {}",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ));
                    if let Some(n) = report.notice() {
                        st.toast(n);
                    }
                }
                Err(e) => st.error(e),
            }
        }
        Format::Audfrm | Format::Pack | Format::Dump => {
            st.save_session_to(path);
            if !st.session_dirty {
                st.sessions.storage = None;
            }
        }
    }
    if let Some(m) = kept {
        let had = !m.is_empty();
        st.session.markers = m;
        if had && d.format != Format::Sesx {
            // The file has none; the session still has them.
            st.session_dirty = true;
        }
    }
    st.prefs.session_folder = Some(folder.clone());
    st.prefs.session_recent.retain(|f| f != &folder);
    st.prefs.session_recent.insert(0, folder);
    st.prefs.session_recent.truncate(RECENT);
    st.prefs.save();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::StoragePref;

    #[test]
    fn save_as_opens_with_the_session_name_and_its_own_format() {
        let mut st = State::new();
        st.prefs.session_storage = StoragePref::Folder;
        st.session.name = "Demo: take 2".into();
        open(&mut st);
        let d = st.session_save.as_ref().expect("the dialog opens");
        assert!(!d.name.contains(':'), "a name a file can have: {}", d.name);
        assert_eq!(d.format, Format::Audfrm);
        assert!(d.markers);
        // Saving as before (not Save As) a session with no file opens it too.
        st.session_save = None;
        assert!(!st.save_front(false));
        assert!(st.session_save.is_some());
    }

    fn click(st: &mut State, label: &str) {
        let mut ui = crate::feature_tests::Ui::new(1200.0, 800.0);
        for _ in 0..3 {
            ui.frame(vec![], |ctx| show(ctx, st));
        }
        let at = ui
            .find(label)
            .unwrap_or_else(|| panic!("no {label}: {:?}", ui.texts()));
        ui.frame(vec![egui::Event::PointerMoved(at)], |ctx| show(ctx, st));
        ui.frame(vec![crate::feature_tests::Ui::press(at, true)], |ctx| {
            show(ctx, st)
        });
        ui.frame(vec![crate::feature_tests::Ui::press(at, false)], |ctx| {
            show(ctx, st)
        });
    }

    #[test]
    fn the_dialog_saves_asks_before_replacing_and_can_leave_markers_out() {
        // Saving writes saveas.json too, which another test checks.
        crate::feature_tests::with_data_files(&["prefs.json", "saveas.json", "export.json"], || {
            let dir = crate::feature_tests::folder("session-save-as");
            let mut st = State::new();
            st.prefs.backups = false;
            st.prefs.session_storage = StoragePref::Folder;
            st.session.name = "Gig".into();
            st.session.markers.push(af2_core::session::Marker {
                name: "Chorus".into(),
                time: 4.0,
                length: 0.0,
                kind: Default::default(),
                ext_id: None,
            });
            st.session_dirty = true;
            open(&mut st);
            st.session_save.as_mut().unwrap().folder = dir.clone();
            st.session_save.as_mut().unwrap().format = Format::Dump;
            click(&mut st, "OK");
            let path = dir.join("Gig.af2");
            assert!(st.session_save.is_none(), "closed");
            assert!(path.is_file());
            assert_eq!(st.session_path.as_deref(), Some(path.as_path()));
            assert!(!st.session_dirty);
            assert_eq!(
                st.prefs.session_folder.as_deref(),
                Some(dir.as_path()),
                "the folder is remembered"
            );
            assert_eq!(st.prefs.session_recent.first(), Some(&dir));
            // Saved again over itself without markers: no question, the
            // file has none, the session keeps them (so it is still unsaved).
            open(&mut st);
            {
                let d = st.session_save.as_mut().unwrap();
                assert_eq!(d.folder, dir, "starts in the session's folder");
                d.format = Format::Dump;
                d.markers = false;
            }
            click(&mut st, "OK");
            let saved =
                af2_core::Session::from_json(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert!(saved.markers.is_empty());
            assert_eq!(st.session.markers.len(), 1);
            assert!(st.session_dirty);
            // Another name that is taken: asked first.
            let other = dir.join("Taken.af2");
            std::fs::write(&other, "keep me").unwrap();
            open(&mut st);
            {
                let d = st.session_save.as_mut().unwrap();
                d.format = Format::Dump;
                d.name = "Taken".into();
            }
            click(&mut st, "OK");
            assert!(
                st.session_save.as_ref().is_some_and(|d| d.confirm),
                "asks before replacing"
            );
            assert_eq!(std::fs::read_to_string(&other).unwrap(), "keep me");
            click(&mut st, "Cancel");
            assert!(
                st.session_save.as_ref().is_some_and(|d| !d.confirm),
                "back to the dialog"
            );
            assert_eq!(std::fs::read_to_string(&other).unwrap(), "keep me");
            click(&mut st, "OK");
            click(&mut st, "Replace");
            assert!(st.session_save.is_none());
            assert_eq!(st.session_path.as_deref(), Some(other.as_path()));
            assert_eq!(
                st.session.name, "Taken",
                "Save As names the session after its file"
            );
            // A copy for Audition: the session keeps its own file.
            open(&mut st);
            st.session_save.as_mut().unwrap().format = Format::Sesx;
            click(&mut st, "OK");
            assert!(dir.join("Taken.sesx").is_file());
            assert_eq!(st.session_path.as_deref(), Some(other.as_path()));
            // Cancel and Escape close it without saving.
            open(&mut st);
            click(&mut st, "Cancel");
            assert!(st.session_save.is_none());
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    /// The dialog's text after a few frames.
    fn texts(st: &mut State) -> Vec<String> {
        let mut ui = crate::feature_tests::Ui::new(1200.0, 800.0);
        for _ in 0..3 {
            ui.frame(vec![], |ctx| show(ctx, st));
        }
        ui.texts()
    }

    #[test]
    fn save_as_starts_at_the_settings_default_and_says_what_it_means() {
        crate::feature_tests::with_data_files(&["prefs.json", "recent-sessions.json", "saveas.json", "export.json"], || {
            let mut st = State::new();
            // No question first: straight to Save As, at the default.
            st.prefs.session_storage = StoragePref::OneFile;
            st.session.name = "New".into();
            open(&mut st);
            assert_eq!(st.session_save.as_ref().unwrap().format, Format::Pack);
            let t = texts(&mut st);
            assert!(
                t.iter().any(|x| x.starts_with("Everything is inside this one file")
                    && x.contains("Audiform 1 can't open it")),
                "{t:?}"
            );
            assert!(st.session_save.is_some(), "still open");
            // The first Ctrl+S of a new session is the same Save As.
            st.session_save = None;
            assert!(!st.save_front(false));
            assert_eq!(st.session_save.as_ref().unwrap().format, Format::Pack);
            st.session_save = None;
            // The folder default, and its own line (with the folder's name).
            st.prefs.session_storage = StoragePref::Folder;
            st.prefs.media_folder = "Audio".into();
            open(&mut st);
            assert_eq!(st.session_save.as_ref().unwrap().format, Format::Audfrm);
            let t = texts(&mut st);
            assert!(
                t.iter().any(|x| x.contains("the Audio folder beside the session file")
                    && x.contains("Audiform 1 opens")),
                "{t:?}"
            );
            st.session_save = None;
            // Set in Session Properties: that, whatever the setting says.
            st.set_storage(Storage::OneFile);
            open(&mut st);
            assert_eq!(st.session_save.as_ref().unwrap().format, Format::Pack);
            st.session_save = None;
        });
    }

    #[test]
    fn the_format_chosen_in_save_as_is_how_the_session_keeps_its_audio() {
        crate::feature_tests::with_data_files(&["prefs.json", "recent-sessions.json", "saveas.json", "export.json"], || {
            let dir = crate::feature_tests::folder("session-save-format-decides");
            let mut st = State::new();
            st.prefs.backups = false;
            st.prefs.session_storage = StoragePref::Folder;
            st.session.name = "Gig".into();
            // The default says folder; one file is picked instead.
            open(&mut st);
            {
                let d = st.session_save.as_mut().unwrap();
                assert_eq!(d.format, Format::Audfrm);
                d.folder = dir.clone();
                d.format = Format::Pack;
            }
            click(&mut st, "OK");
            let pack = dir.join("Gig.audpack");
            assert!(st.session_save.is_none(), "closed");
            assert!(pack.is_file());
            assert_eq!(st.session_path.as_deref(), Some(pack.as_path()));
            assert_eq!(st.storage(), Storage::OneFile);
            // A later Ctrl+S keeps it: same file, no dialog.
            st.session_dirty = true;
            assert!(st.save_front(false));
            assert!(st.session_save.is_none());
            assert_eq!(st.session_path.as_deref(), Some(pack.as_path()));
            assert!(!dir.join("Gig.audfrm").exists());
            // Save As again starts at the session's own way, not the setting.
            open(&mut st);
            assert_eq!(st.session_save.as_ref().unwrap().format, Format::Pack);
            // And picking the folder there switches it.
            {
                let d = st.session_save.as_mut().unwrap();
                d.format = Format::Audfrm;
                d.name = "Gig folder".into();
            }
            click(&mut st, "OK");
            let audfrm = dir.join("Gig folder.audfrm");
            assert!(audfrm.is_file());
            assert_eq!(st.session_path.as_deref(), Some(audfrm.as_path()));
            assert_eq!(st.storage(), Storage::Folder);
            st.session_dirty = true;
            assert!(st.save_front(false));
            assert_eq!(st.session_path.as_deref(), Some(audfrm.as_path()));
            // The setting was not changed by any of it.
            assert_eq!(st.prefs.session_storage, StoragePref::Folder);
            let _ = std::fs::remove_dir_all(&dir);
        });
    }
}
