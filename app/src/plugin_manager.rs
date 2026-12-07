// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Audio Plug-In Manager. A scan bar on top, then four pages:
//!
//! - **Plug-ins**: every plug-in found, in a table sorted by any column
//!   (name, maker, format, type, category, delay, window, status), with a
//!   search box and format, type and status filters. Each row can be
//!   turned off (left out of menus). A details pane under the table shows
//!   the selected plug-in's file, class id and so on, with Turn Off,
//!   Rescan and Show File, and an instrument's menu category.
//! - **Problems**: bundles that could not be read (crashed, timed out,
//!   not a plug-in) and plug-ins only read in part, each with why, and a
//!   button to try again.
//! - **Folders**: where plug-ins are looked for, with how many each holds,
//!   and the native (Rust) plug-ins' folder.
//! - **Processes**: which makers' plug-ins share a process.
//!
//! Native (Rust) plug-ins (`native_plugins.rs`) list here too, as format
//! "Native"; their files' problems show on the Problems page.
//!
//! VST2 plug-ins also installed as VST3 are hidden from menus unless the
//! user asks for both (see `plugin_view.rs`); here they show as hidden.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use egui::{vec2, Align2, FontId, RichText, Sense, Stroke};

use af2_vst3::manager;
use af2_vst3::registry::ScanProgress;

use crate::i18n::tr;
use crate::plugin_view;
use crate::state::State;
use crate::theme::{c, ca, lerp, Theme};

const ROW_H: f32 = 22.0;
const DETAILS_H: f32 = 168.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Plugins,
    Problems,
    Folders,
    Processes,
}

/// A table column (also what the table is sorted by).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Col {
    #[default]
    Name,
    Maker,
    Format,
    Kind,
    Category,
    Delay,
    Window,
    Status,
}

/// The status filter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Show {
    #[default]
    All,
    InMenus,
    Off,
    Hidden,
    Partial,
}

impl Show {
    const ALL: [Show; 5] = [
        Show::All,
        Show::InMenus,
        Show::Off,
        Show::Hidden,
        Show::Partial,
    ];
    fn name(self) -> &'static str {
        match self {
            Show::All => "Any status",
            Show::InMenus => "In menus",
            Show::Off => "Turned off",
            Show::Hidden => "Hidden duplicates",
            Show::Partial => "Read in part",
        }
    }
}

#[derive(Default)]
struct Mgr {
    open: bool,
    tab: Tab,
    find: String,
    /// 0 any, 1 VST3, 2 VST2, 3 native.
    format: usize,
    /// 0 any, 1 effects, 2 instruments.
    kind: usize,
    show: Show,
    sort: Col,
    desc: bool,
    selected: Option<String>,
    scroll_to_selected: bool,
    scan: Option<Arc<ScanProgress>>,
    new_folder: String,
    maker_find: String,
    new_group: String,
}

thread_local! {
    static MGR: RefCell<Mgr> = RefCell::new(Mgr::default());
}

pub fn open() {
    MGR.with(|m| m.borrow_mut().open = true);
}

/// Opens the manager on plug-in `cid`, selected and in view.
pub fn reveal(cid: &str) {
    MGR.with(|m| {
        let mut m = m.borrow_mut();
        m.open = true;
        m.tab = Tab::Plugins;
        m.find.clear();
        m.format = 0;
        m.kind = 0;
        m.show = Show::All;
        m.selected = Some(cid.to_ascii_uppercase());
        m.scroll_to_selected = true;
    });
}

/// For screenshots: opens on a page (`problems`, `folders`,
/// `processes`; the plug-ins otherwise, the first selected).
pub fn shot(page: &str) {
    let first = manager()
        .registry()
        .plugins
        .first()
        .map(|f| f.info.cid.clone());
    MGR.with(|m| {
        let mut m = m.borrow_mut();
        m.open = true;
        m.tab = match page {
            "problems" => Tab::Problems,
            "folders" => Tab::Folders,
            "processes" => Tab::Processes,
            _ => Tab::Plugins,
        };
        m.selected = first.map(|c| c.to_ascii_uppercase());
    });
}

#[cfg(test)]
pub fn is_open() -> bool {
    MGR.with(|m| m.borrow().open)
}

// ------------------------------------------------------------ rows

/// One plug-in as the table shows it.
#[derive(Clone, Debug, Default)]
pub struct Row {
    pub cid: String,
    pub name: String,
    pub maker: String,
    pub format: &'static str,
    pub instrument: bool,
    /// The menu category (an effect's group, an instrument's category).
    pub category: String,
    /// What the plug-in itself says (`Fx|Dynamics`).
    pub raw_category: String,
    pub user_category: bool,
    pub delay: u32,
    pub window: bool,
    pub on: bool,
    /// Its preferred copy's name, for a plug-in also installed in a
    /// format menus prefer (a VST2 also installed as VST3 or CLAP, a VST3
    /// also installed as CLAP).
    pub twin: Option<String>,
    /// That copy's format (empty: VST3).
    pub twin_format: &'static str,
    /// The twin is hidden from menus (the user did not ask for both).
    pub twin_hidden: bool,
    pub note: Option<String>,
    pub bundle: PathBuf,
    pub version: String,
    pub params: usize,
    pub sidechain: bool,
}

impl Row {
    pub fn kind(&self) -> &'static str {
        if self.instrument {
            "Instrument"
        } else {
            "Effect"
        }
    }

    pub fn in_menus(&self) -> bool {
        self.on && !self.twin_hidden
    }

    /// The preferred copy's format.
    fn twin_fmt(&self) -> &'static str {
        if self.twin_format.is_empty() {
            "VST3"
        } else {
            self.twin_format
        }
    }

    pub fn status(&self) -> String {
        if !self.on {
            "Turned off".into()
        } else if self.twin_hidden {
            format!("Hidden: {} version installed", self.twin_fmt())
        } else if self.note.is_some() {
            "Read in part".into()
        } else if self.twin.is_some() {
            format!("In menus ({} too)", self.twin_fmt())
        } else {
            "In menus".into()
        }
    }

    fn text(&self, col: Col) -> String {
        match col {
            Col::Name => self.name.clone(),
            Col::Maker => self.maker.clone(),
            Col::Format => self.format.into(),
            Col::Kind => self.kind().into(),
            Col::Category => self.category.clone(),
            Col::Delay => {
                if self.delay == 0 {
                    "none".into()
                } else {
                    format!("{} smp", self.delay)
                }
            }
            Col::Window => if self.window { "yes" } else { "controls" }.into(),
            Col::Status => self.status(),
        }
    }
}

/// Every plug-in in the registry as a row, then the native ones.
pub fn rows() -> Vec<Row> {
    let mut rows = vst_rows();
    let reg = manager().registry();
    for lib in af2_native::manager().plugins() {
        let f = crate::native_plugins::found_lib(&lib);
        let i = lib.info();
        rows.push(Row {
            name: i.name.clone(),
            maker: f.maker(),
            format: crate::native_plugins::FORMAT,
            instrument: i.is_instrument(),
            category: if i.is_instrument() {
                crate::native_plugins::MENU.to_string()
            } else {
                crate::plugins::menu_group(&i.category).to_string()
            },
            raw_category: i.category.clone(),
            user_category: false,
            delay: 0,
            window: false,
            on: !reg.is_disabled(&f.info.cid),
            twin: None,
            twin_format: "",
            twin_hidden: false,
            note: None,
            bundle: lib.path.clone(),
            version: i.version.clone(),
            params: i.params.iter().filter(|p| !p.hidden).count(),
            sidechain: false,
            cid: f.info.cid,
        });
    }
    rows
}

/// A native plug-in's row (they reload rather than rescan).
fn is_native_row(r: &Row) -> bool {
    r.format == crate::native_plugins::FORMAT
}

fn vst_rows() -> Vec<Row> {
    let prefs = plugin_view::prefs();
    let reg = manager().registry();
    let twins = plugin_view::twins(&reg.plugins);
    reg.plugins
        .iter()
        .map(|f| {
            let cid = f.info.cid.to_ascii_uppercase();
            let twin = twins.get(&cid).cloned();
            let twin_format = twin.as_ref().map_or("", |t| t.format);
            let twin = twin.map(|t| t.name);
            let (category, user) = if f.info.instrument {
                let u = plugin_view::user_group(&prefs, &cid);
                let user = u.is_some();
                (
                    u.unwrap_or_else(|| plugin_view::auto_group(f).to_string()),
                    user,
                )
            } else {
                (crate::plugins::menu_group(&f.category()).to_string(), false)
            };
            Row {
                name: f.info.name.clone(),
                maker: f.maker(),
                format: f.format_name(),
                instrument: f.info.instrument,
                category,
                raw_category: f.info.sub_categories.clone(),
                user_category: user,
                delay: f.info.latency,
                window: f.info.has_editor,
                on: !reg.is_disabled(&f.info.cid),
                twin_hidden: twin.is_some() && !prefs.show_vst2_twins,
                twin,
                twin_format,
                note: f.info.note.clone(),
                bundle: f.bundle.clone(),
                version: f.info.version.clone(),
                params: f.info.params.iter().filter(|p| !p.hidden).count(),
                sidechain: f.info.sidechain,
                cid,
            }
        })
        .collect()
}

/// The rows the filters let through.
pub fn filtered(rows: &[Row], find: &str, format: usize, kind: usize, show: Show) -> Vec<usize> {
    let words: Vec<String> = find.split_whitespace().map(|w| w.to_lowercase()).collect();
    rows.iter()
        .enumerate()
        .filter(|(_, r)| match format {
            1 => r.format == "VST3",
            2 => r.format == "VST2",
            3 => r.format == crate::native_plugins::FORMAT,
            4 => r.format == "CLAP",
            _ => true,
        })
        .filter(|(_, r)| match kind {
            1 => !r.instrument,
            2 => r.instrument,
            _ => true,
        })
        .filter(|(_, r)| match show {
            Show::All => true,
            Show::InMenus => r.in_menus(),
            Show::Off => !r.on,
            Show::Hidden => r.twin_hidden,
            Show::Partial => r.note.is_some(),
        })
        .filter(|(_, r)| {
            if words.is_empty() {
                return true;
            }
            let hay = format!(
                "{} {} {} {} {} {}",
                r.name,
                r.maker,
                r.category,
                r.format,
                r.kind(),
                r.raw_category
            )
            .to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .map(|(k, _)| k)
        .collect()
}

/// Sorts row indices by a column (names break ties).
pub fn sort(rows: &[Row], idx: &mut [usize], col: Col, desc: bool) {
    idx.sort_by(|&a, &b| {
        let (x, y) = (&rows[a], &rows[b]);
        let o = match col {
            Col::Delay => x.delay.cmp(&y.delay),
            Col::Window => x.window.cmp(&y.window),
            _ => x.text(col).to_lowercase().cmp(&y.text(col).to_lowercase()),
        };
        let o = if desc { o.reverse() } else { o };
        o.then_with(|| x.name.to_lowercase().cmp(&y.name.to_lowercase()))
    });
}

// ------------------------------------------------------------ scanning

/// Scans `bundles` off the UI thread.
fn scan_bundles(bundles: Vec<PathBuf>) {
    let progress = Arc::new(ScanProgress::default());
    MGR.with(|m| m.borrow_mut().scan = Some(progress.clone()));
    let m = manager();
    let exe = m.host_exe();
    std::thread::spawn(move || {
        af2_vst3::registry::scan_into(m.registry_mutex(), &exe, bundles, &progress);
        // Windows plug-ins this system can't load, for the hint. Read
        // without holding the list, which the interface draws from.
        let folders = m.registry_mutex().lock().unwrap().scan_folders();
        let windows = af2_vst3::registry::windows_only_in(&folders);
        m.registry_mutex().lock().unwrap().windows_only = windows;
        let _ = m.save_registry();
    });
}

/// Scans new and changed plug-ins (or, `all`, every one).
fn start_scan(all: bool) {
    let bundles = {
        let mut reg = manager().registry();
        reg.forget_missing();
        reg.due(all)
    };
    scan_bundles(bundles);
}

fn scanning() -> bool {
    MGR.with(|m| {
        m.borrow()
            .scan
            .as_ref()
            .is_some_and(|s| !s.finished.load(Ordering::SeqCst))
    })
}

fn save() {
    let _ = manager().save_registry();
}

fn set_on(cid: &str, on: bool) {
    manager().registry().set_disabled(cid, !on);
    save();
    // A native plug-in turned off stops standing in (and back).
    crate::native_plugins::stand_ins_moved();
}

// ------------------------------------------------------------ window

/// Draws the manager while it is open.
pub fn window(ctx: &egui::Context, st: &mut State) {
    if !MGR.with(|m| m.borrow().open) {
        return;
    }
    let th = st.theme.clone();
    let mut keep = true;
    crate::ui::popup(
        ctx,
        egui::Id::new(("af2-popup", "plugins.rs", 0)),
        RichText::new(tr("Audio Plug-In Manager")).strong(),
    )
    .id(egui::Id::new("plugin-manager"))
    .open(&mut keep)
    .default_size([1000.0, 640.0])
    .min_width(780.0)
    .min_height(440.0)
    .resizable(true)
    .collapsible(false)
    .show(ctx, |ui| body(ui, st, &th));
    if !keep {
        // Closing during a scan stops it; what was read so far is kept.
        MGR.with(|m| {
            let mut m = m.borrow_mut();
            m.open = false;
            if let Some(s) = &m.scan {
                s.stop.store(true, Ordering::SeqCst);
            }
        });
    }
}

fn dim(th: &Theme, t: impl Into<String>) -> RichText {
    RichText::new(t.into()).size(11.0).color(c(th.text_dim))
}

fn body(ui: &mut egui::Ui, st: &mut State, th: &Theme) {
    scan_bar(ui, th);
    let (total, failed, partial, folders) = {
        let reg = manager().registry();
        (
            reg.plugins.len() + af2_native::manager().plugins().len(),
            reg.failed.len() + af2_native::manager().errors().len(),
            reg.plugins.iter().filter(|f| f.info.note.is_some()).count(),
            reg.scan_folders().len() + 1,
        )
    };
    ui.add_space(2.0);
    let mut tab = MGR.with(|m| m.borrow().tab);
    let tabs = [Tab::Plugins, Tab::Problems, Tab::Folders, Tab::Processes];
    let names = [
        format!("Plug-ins  {total}"),
        if failed + partial > 0 {
            format!("Problems  {}", failed + partial)
        } else {
            "Problems".into()
        },
        format!("Folders  {folders}"),
        "Processes".to_string(),
    ];
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut k = tabs.iter().position(|t| *t == tab).unwrap_or(0);
    if crate::widgets::segmented(
        ui,
        &mut k,
        &names,
        &[
            "Every plug-in found",
            "Plug-ins that could not be read, and why",
            "Where plug-ins are looked for",
            "Which plug-ins share a process",
        ],
    )
    .changed()
    {
        tab = tabs[k];
        MGR.with(|m| m.borrow_mut().tab = tab);
    }
    ui.add_space(4.0);
    match tab {
        Tab::Plugins => plugins_page(ui, st, th),
        Tab::Problems => problems_page(ui, th),
        Tab::Folders => folders_page(ui, st, th),
        Tab::Processes => processes_page(ui, st, th),
    }
    // Every page keeps the window's size (no jumping between pages).
    let rest = ui.available_size();
    if rest.x > 0.0 && rest.y > 0.0 {
        ui.allocate_space(rest);
    }
}

fn scan_bar(ui: &mut egui::Ui, th: &Theme) {
    let scan = MGR.with(|m| m.borrow().scan.clone());
    let running = scanning();
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!running, egui::Button::new(tr("Scan for Plug-Ins")))
            .on_hover_text(tr("Read new and changed plug-ins, and try failed ones again"))
            .clicked()
        {
            start_scan(false);
        }
        if ui
            .add_enabled(!running, egui::Button::new(tr("Rescan All")))
            .on_hover_text(tr("Read every plug-in again"))
            .clicked()
        {
            start_scan(true);
        }
        if ui
            .button(tr("Reload Native Plug-ins"))
            .on_hover_text(tr("Load native (Rust) plug-ins added or rebuilt since; running ones keep their settings"))
            .clicked()
        {
            crate::native_plugins::ask_reload();
        }
        if running {
            if ui
                .button(tr("Stop"))
                .on_hover_text(tr("Stop scanning. What was read so far is kept; Scan reads the rest later."))
                .clicked()
            {
                if let Some(s) = &scan {
                    s.stop.store(true, Ordering::SeqCst);
                }
            }
            if let Some(s) = &scan {
                let done = s.done.load(Ordering::SeqCst);
                let total = s.total.load(Ordering::SeqCst).max(1);
                ui.add(
                    egui::ProgressBar::new(done as f32 / total as f32)
                        .desired_width(ui.available_width().min(420.0))
                        .text(format!("{done} of {total}: {}", s.current.lock().unwrap())),
                );
            }
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        } else {
            let (n, fx, inst, v2, hidden, clap) = summary();
            ui.label(dim(
                th,
                format!(
                    "{n} plug-ins: {fx} effects, {inst} instruments, {clap} CLAP, {v2} VST2 ({hidden} hidden as duplicates)"
                ),
            ));
            if let Some(s) = &scan {
                ui.label(dim(
                    th,
                    format!("· last scan read {}", s.done.load(Ordering::SeqCst)),
                ));
            }
        }
    });
    let windows = manager().registry().windows_only.clone();
    if !windows.is_empty() && !running {
        windows_hint(ui, th, &windows);
    }
    if manager().registry().stale && !running {
        ui.label(
            RichText::new(tr("The plug-in list is from an older version: scan again."))
                .color(c(th.accent_alt)),
        );
    }
}

/// Windows plug-ins were found that this system can't load: how many, and
/// that yabridge runs them, rather than leaving them out without a word.
fn windows_hint(ui: &mut egui::Ui, th: &Theme, windows: &[PathBuf]) {
    let names: Vec<String> = windows
        .iter()
        .take(12)
        .map(|p| {
            p.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
        .collect();
    let more = windows.len().saturating_sub(names.len());
    let mut list = names.join("\n");
    if more > 0 {
        list.push_str(&format!("\n{}", crate::i18n::fill(tr("… {0} more"), &[&more])));
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(dim(
            th,
            crate::i18n::fill(
                tr("{0} Windows plug-ins were found that can't load on this system. yabridge runs Windows plug-ins on Linux; AudiForm 2 then finds them on the next scan."),
                &[&windows.len()],
            ),
        ))
        .on_hover_text(list);
        ui.hyperlink_to(tr("About yabridge"), "https://github.com/robbert-vdh/yabridge");
    });
}

/// (plug-ins, effects, instruments, VST2s, copies hidden as twins, CLAPs).
fn summary() -> (usize, usize, usize, usize, usize, usize) {
    let reg = manager().registry();
    let n = reg.plugins.len();
    let inst = reg.plugins.iter().filter(|f| f.info.instrument).count();
    let v2 = reg.plugins.iter().filter(|f| f.is_vst2()).count();
    let hidden = plugin_view::hidden_in_menus(&reg.plugins).len();
    let clap = reg.plugins.iter().filter(|f| f.is_clap()).count();
    (n, n - inst, inst, v2, hidden, clap)
}

// ------------------------------------------------------------ plug-ins page

/// The table's columns, their headings and widths (the name takes what is
/// left).
const COLS: [(Col, &str, f32); 8] = [
    (Col::Name, "Name", 0.0),
    (Col::Maker, "Maker", 150.0),
    (Col::Format, "Format", 58.0),
    (Col::Kind, "Type", 80.0),
    (Col::Category, "Category", 132.0),
    (Col::Delay, "Delay", 68.0),
    (Col::Window, "Window", 68.0),
    (Col::Status, "Status", 196.0),
];
const CHECK_W: f32 = 26.0;

fn col_widths(total: f32) -> [f32; 8] {
    let fixed: f32 = COLS.iter().map(|c| c.2).sum::<f32>() + CHECK_W;
    let mut w = [0.0; 8];
    for (k, c) in COLS.iter().enumerate() {
        w[k] = if c.2 == 0.0 {
            (total - fixed).max(150.0)
        } else {
            c.2
        };
    }
    w
}

fn plugins_page(ui: &mut egui::Ui, st: &mut State, th: &Theme) {
    let all = rows();
    let (mut find, mut format, mut kind, mut show, sort_by, desc) = MGR.with(|m| {
        let m = m.borrow();
        (m.find.clone(), m.format, m.kind, m.show, m.sort, m.desc)
    });
    // Filters.
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut find)
                .hint_text(tr("\u{1f50d} Find a plug-in, maker or category"))
                .desired_width(250.0),
        );
        crate::widgets::segmented(
            ui,
            &mut format,
            &[
                crate::i18n::mark("Any format"),
                "VST3",
                "VST2",
                crate::i18n::mark("Native"),
                "CLAP",
            ],
            &[],
        );
        crate::widgets::segmented(
            ui,
            &mut kind,
            &[
                crate::i18n::mark("All"),
                crate::i18n::mark("Effects"),
                crate::i18n::mark("Instruments"),
            ],
            &[],
        );
        egui::ComboBox::from_id_salt("pm-show")
            .selected_text(show.name())
            .width(130.0)
            .show_ui(ui, |ui| {
                for s in Show::ALL {
                    ui.selectable_value(&mut show, s, s.name());
                }
            });
    });
    ui.horizontal(|ui| {
        let mut both = plugin_view::prefs().show_vst2_twins;
        if ui
            .checkbox(&mut both, tr("Show Duplicates in Other Formats"))
            .on_hover_text(
                tr("A plug-in installed in more than one format is offered once: as CLAP, else VST3, else VST2. Tick to list every format."),
            )
            .changed()
        {
            plugin_view::edit(|p| p.show_vst2_twins = both);
        }
    });
    let mut idx = filtered(&all, &find, format, kind, show);
    sort(&all, &mut idx, sort_by, desc);
    MGR.with(|m| {
        let mut m = m.borrow_mut();
        m.find = find;
        m.format = format;
        m.kind = kind;
        m.show = show;
    });
    let table_h = (ui.available_height() - DETAILS_H - 30.0).max(140.0);
    let w = col_widths(ui.available_width() - 14.0);
    table_header(ui, th, &w);
    let selected = MGR.with(|m| m.borrow().selected.clone());
    let scroll_to = MGR.with(|m| std::mem::take(&mut m.borrow_mut().scroll_to_selected));
    let mut area = egui::ScrollArea::vertical()
        .id_salt("pm-table")
        .auto_shrink([false, false])
        .max_height(table_h);
    if scroll_to {
        if let Some(pos) = idx
            .iter()
            .position(|&k| Some(&all[k].cid) == selected.as_ref())
        {
            area = area.vertical_scroll_offset((pos as f32 * ROW_H - table_h / 2.0).max(0.0));
        }
    }
    let mut toggled: Option<(String, bool)> = None;
    let mut pick: Option<String> = None;
    let mut rescan: Option<PathBuf> = None;
    area.show_rows(ui, ROW_H, idx.len(), |ui, range| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for n in range {
            let r = &all[idx[n]];
            let sel = selected.as_deref() == Some(r.cid.as_str());
            let act = table_row(ui, th, r, &w, sel, n);
            if let Some(on) = act.toggle {
                toggled = Some((r.cid.clone(), on));
            }
            if act.select {
                pick = Some(r.cid.clone());
            }
            if act.rescan {
                rescan = Some(r.bundle.clone());
            }
        }
    });
    if idx.is_empty() {
        ui.label(dim(
            th,
            if all.is_empty() {
                "No plug-ins found yet. Scan for Plug-Ins reads the folders on the Folders page."
            } else {
                "No plug-in matches the filters."
            },
        ));
    }
    ui.label(dim(th, format!("{} of {} shown", idx.len(), all.len())));
    if let Some((cid, on)) = toggled {
        set_on(&cid, on);
    }
    if let Some(cid) = pick {
        MGR.with(|m| m.borrow_mut().selected = Some(cid));
    }
    if let Some(b) = rescan {
        if af2_native::library::is_library(&b) && b.starts_with(crate::native_plugins::folder()) {
            crate::native_plugins::ask_reload();
        } else {
            scan_bundles(vec![b]);
        }
    }
    ui.separator();
    details(ui, st, th, &all);
}

fn table_header(ui: &mut egui::Ui, th: &Theme, w: &[f32; 8]) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::hover());
    ui.painter()
        .rect_filled(rect, 0.0, lerp(th.panel_raised, th.background, 0.3));
    let (sort_by, desc) = MGR.with(|m| (m.borrow().sort, m.borrow().desc));
    let mut x = rect.left() + CHECK_W;
    for (k, (col, name, _)) in COLS.iter().enumerate() {
        let cell = egui::Rect::from_min_size(egui::pos2(x, rect.top()), vec2(w[k], ROW_H));
        let resp = ui
            .interact(cell, ui.id().with(("pm-head", k)), Sense::click())
            .on_hover_text(format!("Sort by {}", name.to_lowercase()));
        let on = *col == sort_by;
        let text = if on {
            format!("{name} {}", if desc { "\u{25bc}" } else { "\u{25b2}" })
        } else {
            name.to_string()
        };
        ui.painter().with_clip_rect(cell).text(
            cell.left_center() + vec2(6.0, 0.0),
            Align2::LEFT_CENTER,
            text,
            FontId::proportional(11.5),
            if on || resp.hovered() {
                c(th.accent)
            } else {
                c(th.text_dim)
            },
        );
        if resp.clicked() {
            MGR.with(|m| {
                let mut m = m.borrow_mut();
                if m.sort == *col {
                    m.desc = !m.desc;
                } else {
                    m.sort = *col;
                    m.desc = false;
                }
            });
        }
        x += w[k];
    }
    ui.painter().line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0_f32, ca(th.border, 200)),
    );
}

#[derive(Default)]
struct RowAct {
    toggle: Option<bool>,
    select: bool,
    rescan: bool,
}

fn table_row(ui: &mut egui::Ui, th: &Theme, r: &Row, w: &[f32; 8], sel: bool, n: usize) -> RowAct {
    let mut act = RowAct::default();
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
    let p = ui.painter();
    if sel {
        p.rect_filled(rect, 0.0, ca(th.accent, 48));
    } else if resp.hovered() {
        p.rect_filled(rect, 0.0, lerp(th.panel, th.text, 0.07));
    } else if n % 2 == 1 {
        p.rect_filled(rect, 0.0, ca(th.text, 7));
    }
    // The on/off box.
    let bx = egui::Rect::from_center_size(
        egui::pos2(rect.left() + CHECK_W / 2.0, rect.center().y),
        vec2(12.0, 12.0),
    );
    p.rect_stroke(bx, 2.0, Stroke::new(1.0_f32, ca(th.text_dim, 220)));
    if r.on {
        p.rect_filled(bx.shrink(2.5), 1.0, c(th.accent));
    }
    let dimmed = !r.in_menus();
    let mut x = rect.left() + CHECK_W;
    for (k, (col, _, _)) in COLS.iter().enumerate() {
        let cell = egui::Rect::from_min_size(egui::pos2(x, rect.top()), vec2(w[k] - 4.0, ROW_H));
        let mut color = if dimmed { c(th.text_dim) } else { c(th.text) };
        match col {
            Col::Maker | Col::Category | Col::Delay | Col::Window | Col::Kind => {
                color = ca(if dimmed { th.text_dim } else { th.text }, 190);
            }
            Col::Format if r.format == "VST2" => color = ca(th.accent_alt, 230),
            Col::Status if !r.on => color = c(th.text_dim),
            Col::Status if r.twin_hidden || r.note.is_some() => color = c(th.accent_alt),
            Col::Status => color = c(th.accent),
            _ => {}
        }
        let mut text = r.text(*col);
        if *col == Col::Name && r.note.is_some() {
            text = format!("\u{26a0} {text}");
        }
        if *col == Col::Category && r.user_category {
            text = format!("{text} \u{2605}");
        }
        p.with_clip_rect(cell).text(
            cell.left_center() + vec2(6.0, 0.0),
            Align2::LEFT_CENTER,
            text,
            FontId::proportional(12.0),
            color,
        );
        x += w[k];
    }
    if resp.clicked() {
        let at = resp.interact_pointer_pos();
        if at.is_some_and(|q| q.x < rect.left() + CHECK_W) {
            act.toggle = Some(!r.on);
        } else {
            act.select = true;
        }
    }
    let resp = resp.on_hover_text(r.bundle.display().to_string());
    resp.context_menu(|ui| {
        act.select = true;
        if ui
            .button(if r.on { "Turn Off" } else { "Turn On" })
            .on_hover_text(tr("A plug-in turned off is left out of every menu"))
            .clicked()
        {
            act.toggle = Some(!r.on);
            ui.close_menu();
        }
        let rescan = if is_native_row(r) {
            tr("Reload Native Plug-ins")
        } else {
            tr("Rescan This Plug-In")
        };
        if ui.button(rescan).clicked() {
            act.rescan = true;
            ui.close_menu();
        }
        if r.instrument && !is_native_row(r) && ui.button(tr("Move to Category...")).clicked() {
            crate::instrument_picker::ask_category(&r.cid, &r.name);
            ui.close_menu();
        }
        if ui.button(tr("Show File")).clicked() {
            crate::sessions::reveal(&r.bundle);
            ui.close_menu();
        }
    });
    act
}

/// The selected plug-in's details.
fn details(ui: &mut egui::Ui, st: &mut State, th: &Theme, all: &[Row]) {
    let selected = MGR.with(|m| m.borrow().selected.clone());
    let Some(r) = selected.and_then(|s| all.iter().find(|r| r.cid == s)) else {
        ui.add_space(8.0);
        ui.label(dim(
            th,
            "Select a plug-in to see its details. Tick or untick the box to put it in menus or leave it out; right-click a row for more.",
        ));
        return;
    };
    let r = r.clone();
    ui.horizontal_top(|ui| {
        // Left: who it is and what to do with it.
        ui.vertical(|ui| {
            ui.set_width(330.0);
            ui.label(RichText::new(&r.name).size(16.0).strong());
            let mut who = format!("{}  ·  {}  ·  {}", r.maker, r.format, r.kind());
            if !r.version.is_empty() {
                who.push_str(&format!("  ·  version {}", r.version));
            }
            ui.label(dim(th, who));
            let status_color = if !r.on {
                c(th.text_dim)
            } else if r.twin_hidden || r.note.is_some() {
                c(th.accent_alt)
            } else {
                c(th.accent)
            };
            ui.label(RichText::new(r.status()).color(status_color));
            if let Some(t) = &r.twin {
                ui.label(dim(
                    th,
                    if r.twin_hidden {
                        format!("Its {} version, {t}, is offered in menus instead.", r.twin_fmt())
                    } else {
                        format!("Its {} version, {t}, is listed too.", r.twin_fmt())
                    },
                ));
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui
                    .button(if r.on { "Turn Off" } else { "Turn On" })
                    .on_hover_text(tr("A plug-in turned off is left out of every menu"))
                    .clicked()
                {
                    set_on(&r.cid, !r.on);
                }
                if is_native_row(&r) {
                    if ui
                        .button(tr("Reload"))
                        .on_hover_text(tr("Load native plug-ins added or rebuilt since"))
                        .clicked()
                    {
                        crate::native_plugins::ask_reload();
                    }
                } else if ui
                    .add_enabled(!scanning(), egui::Button::new(tr("Rescan")))
                    .on_hover_text(tr("Read this plug-in's file again"))
                    .clicked()
                {
                    scan_bundles(vec![r.bundle.clone()]);
                }
                if ui.button(tr("Show File")).clicked() {
                    crate::sessions::reveal(&r.bundle);
                }
            });
            if r.instrument && !is_native_row(&r) {
                ui.add_space(2.0);
                category_row(ui, th, &r);
            }
            if is_native_row(&r) {
                ui.add_space(2.0);
                ui.label(dim(
                    th,
                    "Runs inside AudiForm 2 on the audio thread, like its own effects. A panic is caught: the plug-in goes silent and its slot offers a reload.",
                ));
                if let Some(lib) = af2_native::manager().find_effect(&r.cid) {
                    crate::native_plugins::manager_stand_ins(ui, st, th, &lib);
                }
            }
        });
        ui.separator();
        // Right: the facts.
        egui::ScrollArea::vertical()
            .id_salt("pm-details")
            .max_height(DETAILS_H - 8.0)
            .show(ui, |ui| {
                egui::Grid::new("pm-facts")
                    .num_columns(2)
                    .spacing([12.0, 3.0])
                    .show(ui, |ui| {
                        let mut fact = |k: &str, v: String| {
                            ui.label(dim(th, k));
                            ui.add(egui::Label::new(RichText::new(v).size(12.0)).truncate());
                            ui.end_row();
                        };
                        fact("File", r.bundle.display().to_string());
                        fact(
                            "Category",
                            if r.raw_category.is_empty() {
                                r.category.clone()
                            } else {
                                format!("{}  (it says {})", r.category, r.raw_category)
                            },
                        );
                        fact(
                            "Delay",
                            if r.delay == 0 {
                                "none".into()
                            } else {
                                format!(
                                    "{} samples at 48 kHz, made up for in playback and export",
                                    r.delay
                                )
                            },
                        );
                        fact(
                            "Window",
                            if r.window {
                                "its own".into()
                            } else {
                                "none: AudiForm 2's controls".into()
                            },
                        );
                        fact("Controls", r.params.to_string());
                        if !r.instrument {
                            fact(
                                "Key input",
                                if r.sidechain { "yes (sidechain)" } else { "no" }.into(),
                            );
                        }
                        if is_native_row(&r) {
                            fact("Id", r.cid.clone());
                            fact("Plug-in ABI", format!("version {}", af2_native::ABI_VERSION));
                        } else {
                            fact("Class id", r.cid.clone());
                        }
                        if let Some(n) = &r.note {
                            fact("Note", n.clone());
                        }
                    });
            });
    });
}

/// An instrument's menu category: a list to pick from and a box for a
/// new one.
fn category_row(ui: &mut egui::Ui, th: &Theme, r: &Row) {
    let p = plugin_view::prefs();
    let auto = manager()
        .registry()
        .find(&r.cid)
        .map_or("Other", plugin_view::auto_group);
    ui.horizontal(|ui| {
        ui.label(dim(th, "Menu category"));
        let mut set: Option<Option<String>> = None;
        egui::ComboBox::from_id_salt(("pm-cat", &r.cid))
            .selected_text(&r.category)
            .width(150.0)
            .show_ui(ui, |ui| {
                for g in plugin_view::all_groups(&p) {
                    let label = if g == auto {
                        format!("{g} (automatic)")
                    } else {
                        g.clone()
                    };
                    if ui.selectable_label(g == r.category, label).clicked() {
                        set = Some((g != auto).then_some(g));
                    }
                }
            });
        let mut typed = MGR.with(|m| m.borrow().new_group.clone());
        let te = ui.add(
            egui::TextEdit::singleline(&mut typed)
                .hint_text(tr("new category"))
                .desired_width(100.0),
        );
        let enter = te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if (ui
            .add_enabled(
                !typed.trim().is_empty(),
                egui::Button::new(tr("Set")).small(),
            )
            .clicked()
            || enter)
            && !typed.trim().is_empty()
        {
            set = Some(Some(typed.trim().to_string()));
            typed.clear();
        }
        MGR.with(|m| m.borrow_mut().new_group = typed);
        if let Some(g) = set {
            plugin_view::set_instrument_group(&r.cid, g.as_deref());
        }
    });
}

// ------------------------------------------------------------ problems page

fn problems_page(ui: &mut egui::Ui, th: &Theme) {
    let native = af2_native::manager().errors();
    if !native.is_empty() {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("Native plug-ins not loaded  ({})", native.len())).strong(),
            );
            if ui.small_button(tr("Reload Native Plug-ins")).clicked() {
                crate::native_plugins::ask_reload();
            }
        });
        for (path, why) in &native {
            problem_card(
                ui,
                th,
                &file_name(path),
                &path.display().to_string(),
                why,
                |ui| {
                    if ui.small_button(tr("Show")).clicked() {
                        crate::sessions::reveal(path);
                    }
                },
            );
        }
        ui.add_space(10.0);
    }
    let (failed, partial) = {
        let reg = manager().registry();
        let partial: Vec<(String, String, String, PathBuf)> = reg
            .plugins
            .iter()
            .filter_map(|f| {
                f.info
                    .note
                    .clone()
                    .map(|n| (f.info.name.clone(), f.maker(), n, f.bundle.clone()))
            })
            .collect();
        (reg.failed.clone(), partial)
    };
    let running = scanning();
    let mut again: Vec<PathBuf> = Vec::new();
    egui::ScrollArea::vertical()
        .id_salt("pm-problems")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if failed.is_empty() && partial.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new(tr("Every plug-in was read in full.")).color(c(th.accent)));
                ui.label(dim(
                    th,
                    "Each plug-in is read in a process of its own, so one that crashes or hangs only ends up listed here.",
                ));
                return;
            }
            if !failed.is_empty() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Could not be read  ({})", failed.len())).strong());
                    if ui
                        .add_enabled(!running, egui::Button::new(tr("Try All Again")).small())
                        .clicked()
                    {
                        again.extend(failed.iter().map(|f| f.bundle.clone()));
                    }
                });
                ui.label(dim(
                    th,
                    "These files crashed, hung or are not plug-ins AudiForm 2 can use. They stay out of menus; a scan tries them again.",
                ));
                for f in &failed {
                    let folder = f
                        .bundle
                        .parent()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    problem_card(ui, th, &file_name(&f.bundle), &folder, &f.error, |ui| {
                        if ui.small_button(tr("Show")).clicked() {
                            crate::sessions::reveal(&f.bundle);
                        }
                        if ui
                            .add_enabled(!running, egui::Button::new(tr("Try Again")).small())
                            .clicked()
                        {
                            again.push(f.bundle.clone());
                        }
                    });
                }
                ui.add_space(10.0);
            }
            if !partial.is_empty() {
                ui.label(RichText::new(format!("Read only in part  ({})", partial.len())).strong());
                ui.label(dim(
                    th,
                    "These were named but not read in full; they are offered in menus, and may lack details such as their controls.",
                ));
                // By file and reason: a shell of hundreds is one entry.
                let mut groups: Vec<(PathBuf, String, Vec<String>)> = Vec::new();
                for (name, _, note, bundle) in &partial {
                    match groups.iter_mut().find(|g| g.0 == *bundle && g.1 == *note) {
                        Some(g) => g.2.push(name.clone()),
                        None => groups.push((bundle.clone(), note.clone(), vec![name.clone()])),
                    }
                }
                for (bundle, note, names) in &groups {
                    let mut who = names.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
                    if names.len() > 4 {
                        who.push_str(&format!(" and {} more", names.len() - 4));
                    }
                    let title = format!("{}  ({})", file_name(bundle), names.len());
                    problem_card(ui, th, &title, &who, note, |ui| {
                        if ui
                            .add_enabled(!running, egui::Button::new(tr("Rescan")).small())
                            .clicked()
                        {
                            again.push(bundle.clone());
                        }
                    });
                }
            }
        });
    if !again.is_empty() {
        again.dedup();
        scan_bundles(again);
    }
}

/// One problem: a title, a dim line after it, the reason under them, and
/// buttons at the right.
fn problem_card(
    ui: &mut egui::Ui,
    th: &Theme,
    title: &str,
    sub: &str,
    why: &str,
    buttons: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::none()
        .fill(ca(th.text, 8))
        .rounding(4.0)
        .inner_margin(egui::Margin::symmetric(8.0, 5.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let row = vec2(ui.available_width(), 22.0);
            ui.allocate_ui_with_layout(
                row,
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    buttons(ui);
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.label(RichText::new(title).strong());
                        ui.add(egui::Label::new(dim(th, sub)).truncate());
                    });
                },
            );
            ui.add(egui::Label::new(RichText::new(why).color(c(th.accent_alt))).wrap());
        });
    ui.add_space(3.0);
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

// ------------------------------------------------------------ folders page

/// The native (Rust) plug-ins' folder, with its buttons.
fn native_folder(ui: &mut egui::Ui, st: &mut State, th: &Theme) {
    ui.label(RichText::new(tr("Native (Rust) plug-ins")).strong());
    let f = crate::native_plugins::folder();
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(RichText::new(f.display().to_string()).monospace()).truncate());
        ui.label(dim(
            th,
            format!("{} loaded", af2_native::manager().plugins().len()),
        ));
    });
    ui.horizontal(|ui| {
        if ui.button(tr("Open Plug-ins Folder")).clicked() {
            crate::native_plugins::open_folder();
        }
        if ui
            .button(tr("Reload Native Plug-ins"))
            .on_hover_text(tr(
                "Load plug-ins added or rebuilt since; running ones keep their settings",
            ))
            .clicked()
        {
            crate::native_plugins::ask_reload();
        }
    });
    ui.label(dim(
        th,
        "Libraries built with the af2-plugin SDK (.dll on Windows, .so on Linux, .dylib on macOS), in this folder or a folder inside it. AudiForm 2 loads a copy, so the file can be rebuilt while it runs; a changed file is reloaded by itself while nothing plays. See docs/native-plugins.md.",
    ));
    crate::native_plugins::stand_ins_switch(ui, st);
    ui.add_space(10.0);
}

fn folders_page(ui: &mut egui::Ui, st: &mut State, th: &Theme) {
    native_folder(ui, st, th);
    let mut changed = false;
    let mut scan_after = false;
    ui.label(dim(
        th,
        "AudiForm 2 looks for VST3 plug-ins (and 64-bit VST2 plug-ins on Windows and Linux) in these folders and the folders inside them.",
    ));
    ui.add_space(4.0);
    {
        let mut reg = manager().registry();
        let count = |reg: &af2_vst3::Registry, f: &Path| {
            reg.plugins
                .iter()
                .filter(|p| p.bundle.starts_with(f))
                .count()
        };
        egui::Grid::new("pm-folders")
            .num_columns(4)
            .striped(true)
            .spacing([12.0, 4.0])
            .show(ui, |ui| {
                for h in ["Searched", "Folder", "Plug-ins", ""] {
                    ui.label(dim(th, h));
                }
                ui.end_row();
                for f in af2_vst3::registry::standard_folders() {
                    let mut on = !reg.skipped.contains(&f);
                    if ui
                        .checkbox(&mut on, "")
                        .on_hover_text(if on {
                            "Searched. Untick to leave this standard folder out."
                        } else {
                            "Left out. Tick to search it again."
                        })
                        .changed()
                    {
                        reg.skipped.retain(|x| *x != f);
                        if !on {
                            reg.skipped.push(f.clone());
                        }
                        changed = true;
                    }
                    ui.label(f.display().to_string());
                    let n = count(&reg, &f);
                    ui.label(dim(
                        th,
                        if f.is_dir() {
                            n.to_string()
                        } else {
                            "not there".into()
                        },
                    ));
                    ui.horizontal(|ui| {
                        ui.label(dim(th, "standard"));
                        if f.is_dir() && ui.small_button(tr("Open")).clicked() {
                            crate::sessions::reveal_dir(&f);
                        }
                    });
                    ui.end_row();
                }
                let mut remove = None;
                for (k, f) in reg.folders.iter().enumerate() {
                    ui.label("");
                    ui.label(f.display().to_string());
                    ui.label(dim(th, count(&reg, f).to_string()));
                    ui.horizontal(|ui| {
                        if ui
                            .small_button(tr("Remove"))
                            .on_hover_text(tr("Stop searching this folder"))
                            .clicked()
                        {
                            remove = Some(k);
                        }
                        if ui.small_button(tr("Open")).clicked() {
                            crate::sessions::reveal_dir(f);
                        }
                    });
                    ui.end_row();
                }
                if let Some(k) = remove {
                    reg.folders.remove(k);
                    changed = true;
                }
            });
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if ui
            .button(tr("Add Folder..."))
            .on_hover_text(tr("Search another folder (scans it at once)"))
            .clicked()
        {
            if let Some(p) = crate::file_dialog::FileDialog::new().pick_folder() {
                let mut reg = manager().registry();
                if !reg.folders.contains(&p) {
                    reg.folders.push(p);
                    changed = true;
                    scan_after = true;
                }
            }
        }
        let mut typed = MGR.with(|m| m.borrow().new_folder.clone());
        ui.add(
            egui::TextEdit::singleline(&mut typed)
                .hint_text(tr("or type a folder"))
                .desired_width(280.0),
        );
        if ui.small_button(tr("Add")).clicked() && !typed.trim().is_empty() {
            let p = PathBuf::from(typed.trim());
            let mut reg = manager().registry();
            if !reg.folders.contains(&p) {
                reg.folders.push(p);
                changed = true;
                scan_after = true;
            }
            typed.clear();
        }
        MGR.with(|m| m.borrow_mut().new_folder = typed);
    });
    if changed {
        save();
    }
    if scan_after && !scanning() {
        start_scan(false);
    }
}

// ------------------------------------------------------------ processes page

fn processes_page(ui: &mut egui::Ui, st: &mut State, th: &Theme) {
    ui.label(dim(
        th,
        "Plug-ins from one maker run together in one process (less memory). Untick a maker to give each of its plug-ins a process of its own, for example one whose plug-ins are unstable, so a crash stops only that plug-in. Takes effect at once: running ones restart, keeping their settings.",
    ));
    ui.label(dim(
        th,
        "Native (Rust) plug-ins run inside AudiForm 2, on the audio thread. A panic in one is caught and only that plug-in stops; a native plug-in that crashes the process some other way (unsafe code) takes AudiForm 2 with it.",
    ));
    ui.add_space(4.0);
    let mut find = MGR.with(|m| m.borrow().maker_find.clone());
    ui.add(
        egui::TextEdit::singleline(&mut find)
            .hint_text(tr("\u{1f50d} Find a maker"))
            .desired_width(220.0),
    );
    let needle = find.trim().to_lowercase();
    MGR.with(|m| m.borrow_mut().maker_find = find);
    let makers: Vec<(String, usize, bool)> = {
        let reg = manager().registry();
        reg.makers()
            .into_iter()
            .filter(|m| needle.is_empty() || m.to_lowercase().contains(&needle))
            .map(|m| {
                let n = reg
                    .plugins
                    .iter()
                    .filter(|f| f.maker().eq_ignore_ascii_case(&m))
                    .count();
                let together = !reg.runs_separately(&m);
                (m, n, together)
            })
            .collect()
    };
    let mut flip: Option<(String, bool)> = None;
    egui::ScrollArea::vertical()
        .id_salt("pm-makers")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("pm-makers-grid")
                .num_columns(3)
                .striped(true)
                .spacing([16.0, 4.0])
                .show(ui, |ui| {
                    for h in ["Run together", "Maker", "Plug-ins"] {
                        ui.label(dim(th, h));
                    }
                    ui.end_row();
                    for (m, n, together) in &makers {
                        let mut on = *together;
                        if ui.checkbox(&mut on, "").changed() {
                            flip = Some((m.clone(), on));
                        }
                        ui.label(m);
                        ui.label(dim(th, n.to_string()));
                        ui.end_row();
                    }
                });
        });
    if let Some((maker, together)) = flip {
        manager().registry().set_separate(&maker, !together);
        // Running ones start again the new way.
        crate::plugins::capture_all(st);
        manager().drop_maker(&maker);
        st.session_version += 1;
        save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, maker: &str, fmt: &'static str, inst: bool, delay: u32) -> Row {
        Row {
            cid: name.to_uppercase(),
            name: name.into(),
            maker: maker.into(),
            format: fmt,
            instrument: inst,
            category: if inst { "Synths" } else { "Dynamics" }.into(),
            delay,
            on: true,
            ..Default::default()
        }
    }

    fn list() -> Vec<Row> {
        let mut v = vec![
            row("Pro-C 2", "FabFilter", "VST3", false, 0),
            row("Serum", "Xfer Records", "VST3", true, 0),
            row("Serum", "Xfer Records", "VST2", true, 0),
            row("Limiter", "Acme", "VST3", false, 512),
            row("Old Verb", "Acme", "VST2", false, 64),
        ];
        v[2].twin = Some("Serum".into());
        v[2].twin_hidden = true;
        v[4].on = false;
        v
    }

    #[test]
    fn status_says_why_a_plug_in_is_not_in_menus() {
        let l = list();
        assert_eq!(l[0].status(), "In menus");
        assert_eq!(l[2].status(), "Hidden: VST3 version installed");
        assert_eq!(l[4].status(), "Turned off");
        let mut both = l[2].clone();
        both.twin_hidden = false;
        assert_eq!(both.status(), "In menus (VST3 too)");
        assert!(both.in_menus());
    }

    #[test]
    fn filters_and_search_narrow_the_table() {
        let l = list();
        assert_eq!(filtered(&l, "", 0, 0, Show::All).len(), 5);
        assert_eq!(filtered(&l, "", 2, 0, Show::All), vec![2, 4]);
        assert_eq!(filtered(&l, "", 0, 2, Show::All), vec![1, 2]);
        assert_eq!(filtered(&l, "", 0, 0, Show::Hidden), vec![2]);
        assert_eq!(filtered(&l, "", 0, 0, Show::Off), vec![4]);
        assert_eq!(filtered(&l, "", 0, 0, Show::InMenus), vec![0, 1, 3]);
        assert_eq!(filtered(&l, "acme dynamics", 0, 0, Show::All), vec![3, 4]);
        assert_eq!(filtered(&l, "XFER vst2", 0, 0, Show::All), vec![2]);
    }

    #[test]
    fn columns_sort_both_ways() {
        let l = list();
        let mut idx: Vec<usize> = (0..l.len()).collect();
        sort(&l, &mut idx, Col::Delay, true);
        assert_eq!(idx[0], 3);
        assert_eq!(idx[1], 4);
        sort(&l, &mut idx, Col::Maker, false);
        assert_eq!(l[idx[0]].maker, "Acme");
        assert_eq!(l[*idx.last().unwrap()].maker, "Xfer Records");
        sort(&l, &mut idx, Col::Format, true);
        assert!(idx[..3].iter().all(|&k| l[k].format == "VST3"));
        sort(&l, &mut idx, Col::Format, false);
        assert!(idx[..2].iter().all(|&k| l[k].format == "VST2"));
        sort(&l, &mut idx, Col::Name, true);
        assert_eq!(l[idx[0]].name, "Serum");
    }

    #[test]
    fn the_manager_opens_on_each_page_without_trouble() {
        let mut st = State::new();
        let mut ui = crate::feature_tests::Ui::new(1300.0, 900.0);
        reveal("NOPE");
        assert!(is_open());
        for tab in [Tab::Plugins, Tab::Problems, Tab::Folders, Tab::Processes] {
            MGR.with(|m| m.borrow_mut().tab = tab);
            for _ in 0..2 {
                ui.frame(vec![], |ctx| window(ctx, &mut st));
            }
            let t = ui.texts();
            assert!(t.iter().any(|x| x == "Audio Plug-In Manager"), "{t:?}");
            assert!(t.iter().any(|x| x.starts_with("Plug-ins")), "{t:?}");
        }
        MGR.with(|m| m.borrow_mut().open = false);
    }
}
