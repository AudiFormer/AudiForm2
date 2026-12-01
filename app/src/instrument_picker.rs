// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The instrument menu: a wide panel under a MIDI track's ▾ with a search
//! box that takes the keyboard at once, the built-in instruments by kind
//! (AF2 Synth models, AF2 Drums kits, sample players), then the plug-in
//! instruments in columns by category (worked out from each plug-in, or
//! the user's own: right-click one to move it). Long categories run on
//! into the next column, so a hundred or more instruments stay in view.

use std::cell::RefCell;

use egui::{Id, RichText};

use af2_core::drums::DrumKit;
use af2_core::synth_model::SynthModel;
use af2_vst3::manager;

use crate::i18n::tr;
use crate::plugin_view;
use crate::state::State;
use crate::theme::{c, Theme};

/// A column's width, a row's height.
const COL_W: f32 = 176.0;
const ROW_H: f32 = 20.0;

/// What the track plays now.
#[derive(Clone, Debug, Default)]
pub struct Current {
    /// The built-in synth's model, when the synth plays.
    pub model: Option<SynthModel>,
    /// AF2 Drums' kit preset, when a kit plays.
    pub kit: Option<DrumKit>,
    pub soundfont: bool,
    /// The plug-in instrument's effect id (`vst3:<id>`).
    pub plugin: Option<String>,
    /// The plug-in instrument stopped.
    pub stopped: bool,
    /// The plug-in instrument's drum roll switch.
    pub drum_roll: Option<bool>,
}

/// What was picked in the menu.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    Synth(SynthModel),
    Kit(DrumKit),
    SoundFont,
    Plugin(String),
    Manager,
    ShowWindow,
    Restart,
    FlipDrumRoll,
}

#[derive(Clone, Debug)]
struct Item {
    label: String,
    group: String,
    hover: String,
    on: bool,
    choice: Choice,
    /// A plug-in's class id.
    cid: Option<String>,
}

/// A cell of the column layout.
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    /// A category's heading (true: it carries on from the column before).
    Head(usize, bool),
    Item(usize),
}

/// Deals groups (name, items) into columns of at most `per_col` rows: a
/// group starts a new column when its heading and first item would not
/// fit, and a group too long for what is left goes on in the next column
/// under its heading again.
pub fn deal(groups: &[(String, Vec<usize>)], per_col: usize) -> Vec<Vec<Cell>> {
    let per_col = per_col.max(2);
    let mut cols: Vec<Vec<Cell>> = vec![Vec::new()];
    for (g, (_, items)) in groups.iter().enumerate() {
        if items.is_empty() {
            continue;
        }
        let used = cols.last().map_or(0, Vec::len);
        if used > 0 && used + 2 > per_col {
            cols.push(Vec::new());
        }
        cols.last_mut().unwrap().push(Cell::Head(g, false));
        for &k in items {
            if cols.last().map_or(0, Vec::len) >= per_col {
                cols.push(vec![Cell::Head(g, true)]);
            }
            cols.last_mut().unwrap().push(Cell::Item(k));
        }
    }
    cols.retain(|c| !c.is_empty());
    cols
}

fn same_id(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The built-in instruments, then the plug-in instruments (not turned off,
/// not hidden as a VST2 twin) by category, then name.
fn items(cur: &Current) -> (Vec<Item>, Vec<Item>) {
    let mut builtin = Vec::new();
    for m in SynthModel::ALL {
        builtin.push(Item {
            label: m.name().to_string(),
            group: "AF2 Synth".into(),
            hover: format!("Built-in synth: {}", m.blurb()),
            on: cur.model == Some(m),
            choice: Choice::Synth(m),
            cid: None,
        });
    }
    for k in DrumKit::ALL {
        builtin.push(Item {
            label: k.name().to_string(),
            group: "AF2 Drums".into(),
            hover: format!("AF2 Drums: {}", k.blurb()),
            on: cur.kit == Some(k),
            choice: Choice::Kit(k),
            cid: None,
        });
    }
    builtin.push(Item {
        label: "SoundFont (.sf2)...".into(),
        group: "Sample Players".into(),
        hover: "Play the track through a SoundFont file".into(),
        on: cur.soundfont,
        choice: Choice::SoundFont,
        cid: None,
    });
    let prefs = plugin_view::prefs();
    let order = plugin_view::all_groups(&prefs);
    let mut plugins: Vec<(usize, Item)> = {
        let reg = manager().registry();
        let hidden = plugin_view::hidden_in_menus(&reg.plugins);
        reg.instruments()
            .into_iter()
            .filter(|f| !hidden.contains(&f.info.cid.to_ascii_uppercase()))
            .map(|f| {
                let id = format!("{}{}", af2_vst3::PREFIX, f.info.cid);
                let group = plugin_view::instrument_group(&prefs, f);
                let rank = order
                    .iter()
                    .position(|g| *g == group)
                    .unwrap_or(order.len());
                let kind = f.instrument_kind().unwrap_or_else(|| "Instrument".into());
                let format = f.format_name();
                (
                    rank,
                    Item {
                        label: f.label(),
                        hover: format!("{}  ·  {}  ·  {format}", f.maker(), kind),
                        on: cur.plugin.as_deref().is_some_and(|p| same_id(p, &id)),
                        group,
                        choice: Choice::Plugin(id),
                        cid: Some(f.info.cid.clone()),
                    },
                )
            })
            .collect()
    };
    // Native (Rust) instruments, in a group of their own after the rest.
    for (id, name, maker, kind) in crate::native_plugins::instruments() {
        plugins.push((
            order.len() + 1,
            Item {
                label: name,
                hover: format!("{maker}  ·  {kind}  ·  {}", crate::native_plugins::FORMAT),
                on: cur.plugin.as_deref().is_some_and(|p| same_id(p, &id)),
                group: crate::native_plugins::MENU.to_string(),
                choice: Choice::Plugin(id),
                cid: None,
            },
        ));
    }
    plugins.sort_by(|a, b| (a.0, a.1.label.to_lowercase()).cmp(&(b.0, b.1.label.to_lowercase())));
    (builtin, plugins.into_iter().map(|p| p.1).collect())
}

/// Groups in first-seen order with their items' indices.
fn grouped(list: &[Item]) -> Vec<(String, Vec<usize>)> {
    let mut out: Vec<(String, Vec<usize>)> = Vec::new();
    for (k, e) in list.iter().enumerate() {
        match out.iter_mut().find(|g| g.0 == e.group) {
            Some(g) => g.1.push(k),
            None => out.push((e.group.clone(), vec![k])),
        }
    }
    out
}

/// The ▾ button and, when open, the menu under it.
pub fn button(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash,
    th: &Theme,
    cur: &Current,
) -> Option<Choice> {
    let id = ui.make_persistent_id(salt);
    let qid = id.with("query");
    let resp = ui
        .button(RichText::new("▾").size(11.0))
        .on_hover_text(tr("Pick the instrument"));
    if resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(id));
        ui.ctx().data_mut(|d| d.insert_temp(qid, String::new()));
    }
    // For screenshots (AF2_OPEN=instrument-menu): the menu opens.
    if let Some(q) = crate::instruments::take_shot_open() {
        ui.memory_mut(|m| m.open_popup(id));
        ui.ctx().data_mut(|d| d.insert_temp(qid, q));
    }
    let mut out = None;
    egui::popup_below_widget(
        ui,
        id,
        &resp,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| out = panel(ui, qid, th, cur),
    );
    if out.is_some() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        ui.memory_mut(|m| {
            if m.is_popup_open(id) {
                m.close_popup();
            }
        });
    }
    out
}

fn heading(ui: &mut egui::Ui, th: &Theme, text: &str) {
    ui.label(
        RichText::new(text.to_uppercase())
            .small()
            .strong()
            .color(c(th.accent)),
    );
}

fn panel(ui: &mut egui::Ui, qid: Id, th: &Theme, cur: &Current) -> Option<Choice> {
    let mut out = None;
    let mut query: String = ui.ctx().data(|d| d.get_temp(qid)).unwrap_or_default();
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
    let (builtin, plugins) = items(cur);
    ui.horizontal(|ui| {
        let te = ui.add(
            egui::TextEdit::singleline(&mut query)
                .hint_text(tr("\u{1f50d} Search instruments"))
                .desired_width(260.0),
        );
        te.request_focus();
        ui.label(
            RichText::new(format!("{} plug-in instruments", plugins.len()))
                .small()
                .color(c(th.text_dim)),
        );
    });
    ui.ctx().data_mut(|d| d.insert_temp(qid, query.clone()));
    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
    let screen = ui.ctx().screen_rect();
    // Down to the screen's foot (the panel opens under the button).
    let max_h =
        (screen.bottom() - ui.min_rect().bottom() - 70.0).clamp(240.0, screen.height() * 0.8);
    let mut item = |ui: &mut egui::Ui, e: &Item, label: &str| {
        // Left-aligned, the column's width; lit when it is the one playing.
        let (rect, r) =
            ui.allocate_exact_size(egui::vec2(COL_W - 8.0, ROW_H - 2.0), egui::Sense::click());
        let fill = if e.on {
            Some(crate::theme::ca(th.accent, 70))
        } else if r.hovered() {
            Some(crate::theme::lerp(th.panel, th.text, 0.12))
        } else {
            None
        };
        if let Some(f) = fill {
            ui.painter().rect_filled(rect, 3.0, f);
        }
        ui.painter().with_clip_rect(rect.shrink(1.0)).text(
            rect.left_center() + egui::vec2(6.0, 0.0),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(13.0),
            if e.on || r.hovered() {
                c(th.text)
            } else {
                crate::theme::lerp(th.text, th.text_dim, 0.25)
            },
        );
        let r = r.on_hover_text(&e.hover);
        if r.clicked() {
            out = Some(e.choice.clone());
        }
        if let Some(cid) = &e.cid {
            r.context_menu(|ui| category_menu(ui, cid, &e.label, &e.group));
        }
    };
    ui.add_space(4.0);
    let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).collect();
    if !words.is_empty() {
        let found: Vec<&Item> = builtin
            .iter()
            .chain(plugins.iter())
            .filter(|e| {
                let hay = format!("{} {} {}", e.label, e.group, e.hover).to_lowercase();
                words.iter().all(|w| hay.contains(w.as_str()))
            })
            .collect();
        if enter {
            if let Some(e) = found.first() {
                return Some(e.choice.clone());
            }
        }
        if found.is_empty() {
            ui.label(
                RichText::new(tr("No instrument matches"))
                    .italics()
                    .color(c(th.text_dim)),
            );
        }
        egui::ScrollArea::vertical()
            .id_salt("instrument-search")
            .max_height(max_h)
            .show(ui, |ui| {
                ui.set_width(2.0 * COL_W);
                for e in found {
                    item(ui, e, &format!("{}  \u{00b7}  {}", e.label, e.group));
                }
            });
    } else {
        // Built-ins on the left, plug-ins beside them, all in view.
        let fit = ((screen.width() - 60.0) / COL_W).floor().clamp(3.0, 9.0) as usize;
        let rows_fit = ((max_h - 40.0) / ROW_H).floor().max(14.0) as usize;
        egui::ScrollArea::vertical()
            .id_salt("instrument-columns")
            .max_height(max_h)
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    let gs = grouped(&builtin);
                    let tall = gs.iter().map(|g| g.1.len()).max().unwrap_or(1) + 1;
                    let used = deal(&gs, tall).len();
                    ui.vertical(|ui| {
                        heading(ui, th, "Built-in");
                        columns(ui, th, &builtin, &gs, tall, &mut item);
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            heading(ui, th, "Plug-in instruments");
                            ui.label(
                                RichText::new(tr("right-click one to move it to a category"))
                                    .small()
                                    .color(c(th.text_dim)),
                            );
                        });
                        if plugins.is_empty() {
                            ui.label(
                                RichText::new(tr(
                                    "None found yet: scan for them in the Audio Plug-In Manager.",
                                ))
                                .color(c(th.text_dim)),
                            );
                            return;
                        }
                        let gs = grouped(&plugins);
                        let room = fit.saturating_sub(used).max(1);
                        let rows: usize = gs.iter().map(|g| g.1.len() + 1).sum();
                        let cols = rows.div_ceil(rows_fit).clamp(1, room);
                        let mut per_col = rows.div_ceil(cols).max(tall.min(rows_fit));
                        // Never wider than the screen: longer columns instead.
                        while deal(&gs, per_col).len() > room {
                            per_col += 2;
                        }
                        columns(ui, th, &plugins, &gs, per_col, &mut item);
                    });
                });
            });
    }
    ui.separator();
    ui.horizontal(|ui| {
        if ui.button(tr("Audio Plug-In Manager...")).clicked() {
            out = Some(Choice::Manager);
        }
        if cur.plugin.is_some() {
            if cur.stopped {
                if ui.button(tr("Restart Instrument")).clicked() {
                    out = Some(Choice::Restart);
                }
            } else if ui.button(tr("Show Instrument Window")).clicked() {
                out = Some(Choice::ShowWindow);
            }
            if let Some(on) = cur.drum_roll {
                let mut v = on;
                if ui
                    .checkbox(&mut v, tr("Drum Roll"))
                    .on_hover_text(tr(
                        "Show this instrument's notes as named drum rows in the Piano Roll",
                    ))
                    .clicked()
                {
                    out = Some(Choice::FlipDrumRoll);
                }
            }
        }
    });
    out
}

/// Groups laid out in columns of `per_col` rows.
fn columns(
    ui: &mut egui::Ui,
    th: &Theme,
    list: &[Item],
    gs: &[(String, Vec<usize>)],
    per_col: usize,
    item: &mut dyn FnMut(&mut egui::Ui, &Item, &str),
) {
    let cols = deal(gs, per_col);
    ui.horizontal_top(|ui| {
        for col in &cols {
            ui.vertical(|ui| {
                ui.set_width(COL_W);
                ui.spacing_mut().item_spacing.y = 2.0;
                for (n, cell) in col.iter().enumerate() {
                    match cell {
                        Cell::Head(g, more) => {
                            if n > 0 {
                                ui.add_space(6.0);
                            }
                            let name = &gs[*g].0;
                            let text = if *more {
                                format!("{name} (more)")
                            } else {
                                name.clone()
                            };
                            heading(ui, th, &text);
                        }
                        Cell::Item(k) => {
                            let e = &list[*k];
                            item(ui, e, &e.label);
                        }
                    }
                }
            });
        }
    });
}

// ------------------------------------------------------------ categories

/// What to ask about: an instrument's class id and name, and the name
/// being typed.
#[derive(Default)]
struct Move {
    cid: String,
    name: String,
    typed: String,
}

thread_local! {
    static MOVE: RefCell<Option<Move>> = const { RefCell::new(None) };
}

/// Asks where instrument `cid` (named `name`) should be listed.
pub fn ask_category(cid: &str, name: &str) {
    MOVE.with(|m| {
        *m.borrow_mut() = Some(Move {
            cid: cid.to_string(),
            name: name.to_string(),
            typed: String::new(),
        })
    });
}

/// A plug-in instrument's right-click menu: moving it to a category.
fn category_menu(ui: &mut egui::Ui, cid: &str, name: &str, now: &str) {
    if ui.button(tr("Move to Category...")).clicked() {
        ask_category(cid, name);
        ui.close_menu();
    }
    let p = plugin_view::prefs();
    for g in plugin_view::user_groups(&p) {
        if g != now && ui.button(format!("Move to {g}")).clicked() {
            plugin_view::set_instrument_group(cid, Some(&g));
            ui.close_menu();
        }
    }
    if plugin_view::user_group(&p, cid).is_some() {
        let auto = manager()
            .registry()
            .find(cid)
            .map_or("Other", plugin_view::auto_group);
        if ui.button(format!("Back to {auto}")).clicked() {
            plugin_view::set_instrument_group(cid, None);
            ui.close_menu();
        }
    }
    ui.separator();
    if ui.button(tr("Show in Plug-In Manager")).clicked() {
        crate::plugin_manager::reveal(cid);
        ui.close_menu();
    }
}

/// The "Instrument Category" window, while one is asked about.
pub fn windows(ctx: &egui::Context, st: &State) {
    let Some((cid, name, mut typed)) = MOVE.with(|m| {
        m.borrow()
            .as_ref()
            .map(|m| (m.cid.clone(), m.name.clone(), m.typed.clone()))
    }) else {
        return;
    };
    let th = &st.theme;
    let p = plugin_view::prefs();
    let auto = manager()
        .registry()
        .find(&cid)
        .map_or("Other", plugin_view::auto_group);
    let now = plugin_view::user_group(&p, &cid).unwrap_or_else(|| auto.to_string());
    let mut open = true;
    let mut done = false;
    let mut set: Option<Option<String>> = None;
    crate::ui::popup(
        ctx,
        Id::new(("af2-popup", "instrument_picker.rs", 0)),
        RichText::new(tr("Instrument Category")).strong(),
    )
    .id(Id::new("instrument-category"))
    .open(&mut open)
    .collapsible(false)
    .resizable(false)
    .show(ctx, |ui| {
        ui.label(format!("List \u{201c}{name}\u{201d} under:"));
        ui.add_space(4.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_min_width(260.0);
            for g in plugin_view::all_groups(&p) {
                let mut text = RichText::new(&g);
                if g == auto {
                    text = RichText::new(format!("{g}  (automatic)"));
                }
                if ui.selectable_label(g == now, text).clicked() {
                    set = Some((g != auto).then(|| g.clone()));
                }
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut typed)
                    .hint_text(tr("New category"))
                    .desired_width(170.0),
            );
            let go = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui
                .add_enabled(!typed.trim().is_empty(), egui::Button::new(tr("Move")))
                .clicked()
                || go)
                && !typed.trim().is_empty()
            {
                set = Some(Some(typed.trim().to_string()));
            }
        });
        ui.label(
            RichText::new(tr("Categories are yours: they are kept in your profile."))
                .small()
                .color(c(th.text_dim)),
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    plugin_view::user_group(&p, &cid).is_some(),
                    egui::Button::new(format!("Back to {auto}")),
                )
                .clicked()
            {
                set = Some(None);
            }
            if ui.button(tr("Close")).clicked() {
                done = true;
            }
        });
    });
    if let Some(g) = set {
        plugin_view::set_instrument_group(&cid, g.as_deref());
        done = true;
    }
    if !open || done {
        MOVE.with(|m| *m.borrow_mut() = None);
    } else {
        MOVE.with(|m| {
            if let Some(m) = m.borrow_mut().as_mut() {
                m.typed = typed;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_categories_run_on_into_the_next_column() {
        let gs = vec![
            ("Synths".to_string(), (0..30).collect::<Vec<_>>()),
            ("Drums".to_string(), (30..33).collect()),
            ("Empty".to_string(), vec![]),
        ];
        let cols = deal(&gs, 12);
        // Every item once, in order.
        let items: Vec<usize> = cols
            .iter()
            .flatten()
            .filter_map(|c| match c {
                Cell::Item(k) => Some(*k),
                _ => None,
            })
            .collect();
        assert_eq!(items, (0..33).collect::<Vec<_>>());
        assert!(cols.iter().all(|c| c.len() <= 12));
        // A column that carries a category on starts with its heading again.
        assert_eq!(cols[1][0], Cell::Head(0, true));
        // Every column starts with a heading; the empty group is left out.
        assert!(cols.iter().all(|c| matches!(c[0], Cell::Head(..))));
        assert!(!cols.iter().flatten().any(|c| *c == Cell::Head(2, false)));
    }

    #[test]
    fn short_groups_share_a_column() {
        let gs = vec![("A".to_string(), vec![0, 1]), ("B".to_string(), vec![2, 3])];
        assert_eq!(deal(&gs, 20).len(), 1);
        // Each its own column when they don't fit together.
        assert_eq!(deal(&gs, 3).len(), 2);
    }

    #[test]
    fn built_ins_are_listed_by_kind_with_the_current_one_marked() {
        let cur = Current {
            kit: Some(DrumKit::LofiPop),
            ..Default::default()
        };
        let (b, _) = items(&cur);
        let gs = grouped(&b);
        let names: Vec<&str> = gs.iter().map(|g| g.0.as_str()).collect();
        assert_eq!(names, ["AF2 Synth", "AF2 Drums", "Sample Players"]);
        assert_eq!(gs[0].1.len(), SynthModel::ALL.len());
        let on: Vec<&str> = b
            .iter()
            .filter(|e| e.on)
            .map(|e| e.label.as_str())
            .collect();
        assert_eq!(on, [DrumKit::LofiPop.name()]);
    }

    #[test]
    fn the_menu_opens_wide_and_picks_a_kit_or_a_search_match() {
        use crate::feature_tests::Ui;
        let th = Theme::default();
        let cur = Current {
            model: Some(SynthModel::Default),
            ..Default::default()
        };
        let mut ui = Ui::new(1400.0, 900.0);
        let mut got = None;
        let run = |ui: &mut Ui, ev: Vec<egui::Event>, got: &mut Option<Choice>| {
            ui.panel(ev, |u| {
                if let Some(c) = button(u, "t", &th, &cur) {
                    *got = Some(c);
                }
            });
        };
        run(&mut ui, vec![], &mut got);
        let b = ui.find("▾").unwrap();
        run(&mut ui, vec![Ui::press(b, true)], &mut got);
        run(&mut ui, vec![Ui::press(b, false)], &mut got);
        run(&mut ui, vec![], &mut got);
        for t in [
            "AF2 SYNTH",
            "AF2 DRUMS",
            "SAMPLE PLAYERS",
            "PLUG-IN INSTRUMENTS",
        ] {
            assert!(ui.find(t).is_some(), "{t}: {:?}", ui.texts());
        }
        let at = ui.find(DrumKit::LofiPop.name()).unwrap();
        run(&mut ui, vec![Ui::press(at, true)], &mut got);
        run(&mut ui, vec![Ui::press(at, false)], &mut got);
        assert_eq!(got, Some(Choice::Kit(DrumKit::LofiPop)));
        // Again, typing a model's name and Enter.
        got = None;
        run(&mut ui, vec![], &mut got);
        run(&mut ui, vec![Ui::press(b, true)], &mut got);
        run(&mut ui, vec![Ui::press(b, false)], &mut got);
        run(&mut ui, vec![], &mut got);
        let m = SynthModel::ALL[SynthModel::ALL.len() - 1];
        run(&mut ui, vec![egui::Event::Text(m.name().into())], &mut got);
        run(
            &mut ui,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
            &mut got,
        );
        assert_eq!(got, Some(Choice::Synth(m)));
    }
}
