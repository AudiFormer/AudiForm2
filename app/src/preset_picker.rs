// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The preset picker: a button like a dropdown that opens a wide panel
//! instead of a long list. The panel has a search box at the top (it takes
//! the keyboard at once: type to narrow, Enter picks the first match,
//! Escape closes) and, with nothing typed, every group side by side in
//! columns, so the whole set is in view without scrolling. Saved presets
//! can be deleted from a right-click.

use egui::{vec2, Id, RichText};

use crate::i18n::tr;
use crate::theme::{c, Theme};

/// One choice in the picker.
#[derive(Clone, Debug, Default)]
pub struct Entry {
    /// Its name as listed.
    pub label: String,
    /// The heading it's listed under ("" for the top, ungrouped ones).
    pub group: String,
    /// A line shown on hover.
    pub hover: Option<String>,
    /// It's the current choice.
    pub on: bool,
    /// Right-click offers to delete it (the user's own presets).
    pub deletable: bool,
}

impl Entry {
    pub fn new(label: impl Into<String>, group: impl Into<String>) -> Self {
        Entry {
            label: label.into(),
            group: group.into(),
            ..Default::default()
        }
    }
    pub fn on(mut self, on: bool) -> Self {
        self.on = on;
        self
    }
    pub fn hover(mut self, h: impl Into<String>) -> Self {
        self.hover = Some(h.into());
        self
    }
    pub fn deletable(mut self) -> Self {
        self.deletable = true;
        self
    }
}

/// What the user did in the picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picked {
    Pick(usize),
    Delete(usize),
}

/// A column's width in points.
const COL_W: f32 = 168.0;

/// The groups in their first-seen order, each with its entries' indices.
pub fn groups(entries: &[Entry]) -> Vec<(&str, Vec<usize>)> {
    let mut out: Vec<(&str, Vec<usize>)> = Vec::new();
    for (k, e) in entries.iter().enumerate() {
        match out.iter_mut().find(|g| g.0 == e.group) {
            Some(g) => g.1.push(k),
            None => out.push((e.group.as_str(), vec![k])),
        }
    }
    out
}

/// The entries matching `query`: every word in the label or the group,
/// ignoring case; in list order.
pub fn matches(entries: &[Entry], query: &str) -> Vec<usize> {
    let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).collect();
    entries
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            let hay = format!("{} {}", e.label, e.group).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .map(|(k, _)| k)
        .collect()
}

/// Groups dealt into `cols` columns, each group to the shortest column so
/// far (a group is never split), keeping the groups' order within a
/// column. Heights count a heading as one row.
pub fn columns(groups: &[(&str, Vec<usize>)], cols: usize) -> Vec<Vec<usize>> {
    let cols = cols.max(1).min(groups.len().max(1));
    let mut out = vec![Vec::new(); cols];
    let mut h = vec![0usize; cols];
    for (g, (name, items)) in groups.iter().enumerate() {
        let k = (0..cols).min_by_key(|&k| (h[k], k)).unwrap_or(0);
        out[k].push(g);
        h[k] += items.len() + usize::from(!name.is_empty()) + 1;
    }
    out
}

/// Shows the picker button and, when open, its panel.
pub fn show(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    selected: RichText,
    width: f32,
    entries: &[Entry],
    th: &Theme,
) -> Option<Picked> {
    let id = ui.make_persistent_id(id_salt);
    let query_id = id.with("query");
    let button = egui::Button::new(selected)
        .min_size(vec2(width, 0.0))
        .wrap_mode(egui::TextWrapMode::Truncate);
    let resp = ui
        .add_sized([width, ui.spacing().interact_size.y], button)
        .on_hover_text(tr("Click to pick; type to search"));
    // The ▾ over the button's right end.
    ui.painter().text(
        resp.rect.right_center() - vec2(8.0, 0.0),
        egui::Align2::RIGHT_CENTER,
        "\u{23f7}",
        egui::FontId::proportional(11.0),
        c(th.text_dim),
    );
    if resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(id));
        ui.ctx()
            .data_mut(|d| d.insert_temp(query_id, String::new()));
    }
    let mut out = None;
    let screen = ui.ctx().screen_rect();
    egui::popup_below_widget(
        ui,
        id,
        &resp,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            out = panel(ui, query_id, entries, th, screen);
        },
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

fn panel(
    ui: &mut egui::Ui,
    query_id: Id,
    entries: &[Entry],
    th: &Theme,
    screen: egui::Rect,
) -> Option<Picked> {
    let mut out = None;
    let mut query: String = ui.ctx().data(|d| d.get_temp(query_id)).unwrap_or_default();
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
    let te = ui.add(
        egui::TextEdit::singleline(&mut query)
            .hint_text(tr("\u{1f50d} Search"))
            .desired_width(COL_W.max(200.0)),
    );
    te.request_focus();
    ui.ctx()
        .data_mut(|d| d.insert_temp(query_id, query.clone()));
    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
    ui.add_space(4.0);
    let mut item = |ui: &mut egui::Ui, k: usize, label: &str| {
        let e = &entries[k];
        let mut r = ui.add_sized([COL_W - 8.0, 18.0], egui::SelectableLabel::new(e.on, label));
        if let Some(h) = &e.hover {
            r = r.on_hover_text(h);
        } else {
            r = r.on_hover_text(&e.label);
        }
        if r.clicked() {
            out = Some(Picked::Pick(k));
        }
        if e.deletable {
            r.context_menu(|ui| {
                if ui
                    .button(format!("Delete \u{201c}{}\u{201d}", e.label))
                    .clicked()
                {
                    out = Some(Picked::Delete(k));
                    ui.close_menu();
                }
            });
        }
    };
    let max_h = (screen.height() * 0.75).max(200.0);
    if !query.trim().is_empty() {
        let found = matches(entries, &query);
        if enter {
            if let Some(&k) = found.first() {
                return Some(Picked::Pick(k));
            }
        }
        if found.is_empty() {
            ui.label(
                RichText::new(tr("Nothing matches"))
                    .italics()
                    .color(c(th.text_dim)),
            );
        }
        egui::ScrollArea::vertical()
            .max_height(max_h)
            .show(ui, |ui| {
                for k in found {
                    let e = &entries[k];
                    let label = if e.group.is_empty() {
                        e.label.clone()
                    } else {
                        format!("{}  \u{00b7}  {}", e.label, e.group)
                    };
                    item(ui, k, &label);
                }
            });
        return out;
    }
    let gs = groups(entries);
    // As many columns as fit on screen, but no more than it takes to keep
    // each column under the panel's height.
    let rows: usize = gs.iter().map(|g| g.1.len() + 2).sum();
    let row_h = 20.0;
    let fit = ((screen.width() - 48.0) / COL_W).floor().max(1.0) as usize;
    let need = ((rows as f32 * row_h) / max_h).ceil().max(1.0) as usize;
    let cols = columns(&gs, need.max(gs.len().min(4)).min(fit));
    egui::ScrollArea::vertical()
        .max_height(max_h)
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                for col in &cols {
                    ui.vertical(|ui| {
                        ui.set_width(COL_W);
                        for &g in col {
                            let (name, items) = &gs[g];
                            if !name.is_empty() {
                                ui.label(
                                    RichText::new(name.to_uppercase())
                                        .small()
                                        .strong()
                                        .color(c(th.accent)),
                                );
                            }
                            for &k in items {
                                item(ui, k, &entries[k].label);
                            }
                            ui.add_space(6.0);
                        }
                    });
                }
            });
        });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> Vec<Entry> {
        let mut v = vec![Entry::new("Default", "")];
        for g in ["Vocal", "Drums", "Bass", "Master"] {
            for n in 0..5 {
                v.push(Entry::new(format!("{g} {n}"), g));
            }
        }
        v.push(Entry::new("My Warm Vox", "Yours").deletable());
        v
    }

    #[test]
    fn groups_keep_first_seen_order() {
        let l = list();
        let g = groups(&l);
        let names: Vec<&str> = g.iter().map(|g| g.0).collect();
        assert_eq!(names, ["", "Vocal", "Drums", "Bass", "Master", "Yours"]);
        assert_eq!(g[1].1.len(), 5);
    }

    #[test]
    fn search_needs_every_word_in_name_or_group() {
        let l = list();
        assert_eq!(matches(&l, "warm").len(), 1);
        assert_eq!(matches(&l, "VOCAL 3").len(), 1);
        assert_eq!(matches(&l, "drums").len(), 5);
        assert!(matches(&l, "nope").is_empty());
        assert_eq!(matches(&l, "yours vox"), vec![21]);
    }

    #[test]
    fn columns_balance_without_splitting_groups() {
        let l = list();
        let g = groups(&l);
        let cols = columns(&g, 3);
        assert_eq!(cols.len(), 3);
        let mut all: Vec<usize> = cols.concat();
        all.sort_unstable();
        assert_eq!(all, (0..g.len()).collect::<Vec<_>>());
        // No column holds more than two of the five-item groups.
        let h = |c: &Vec<usize>| c.iter().map(|&k| g[k].1.len()).sum::<usize>();
        assert!(cols.iter().all(|c| h(c) <= 11));
        // Never more columns than groups.
        assert_eq!(columns(&g[..2], 6).len(), 2);
    }
}

#[cfg(test)]
mod ui_tests {
    use super::*;
    use crate::feature_tests::Ui;

    #[test]
    fn opens_wide_shows_every_group_and_picks_by_click_or_search() {
        let th = crate::theme::Theme::default();
        let mut entries = vec![Entry::new("Default", "")];
        for g in ["Vocal", "Drums", "Bass", "Master", "Guitar", "Keys"] {
            for n in 0..8 {
                entries.push(Entry::new(format!("{g} {n}"), g));
            }
        }
        let mut ui = Ui::new(1200.0, 800.0);
        let mut got = None;
        let run = |ui: &mut Ui, ev: Vec<egui::Event>, got: &mut Option<Picked>| {
            ui.panel(ev, |u| {
                if let Some(p) = show(u, "t", RichText::new("Default"), 180.0, &entries, &th) {
                    *got = Some(p);
                }
            });
        };
        run(&mut ui, vec![], &mut got);
        let b = ui.find("Default").unwrap();
        run(&mut ui, vec![Ui::press(b, true)], &mut got);
        run(&mut ui, vec![Ui::press(b, false)], &mut got);
        run(&mut ui, vec![], &mut got);
        // Every entry of all 49 is drawn at once (no scrolling needed).
        for g in ["Vocal 7", "Keys 7", "Guitar 0", "Master 3"] {
            assert!(ui.find(g).is_some(), "{g} not shown: {:?}", ui.texts());
        }
        let at = ui.find("Bass 5").unwrap();
        run(&mut ui, vec![Ui::press(at, true)], &mut got);
        run(&mut ui, vec![Ui::press(at, false)], &mut got);
        assert_eq!(
            got,
            Some(Picked::Pick(
                entries.iter().position(|e| e.label == "Bass 5").unwrap()
            ))
        );
        // Reopen, type, Enter.
        got = None;
        run(&mut ui, vec![], &mut got);
        let b = ui.find("Default").unwrap();
        run(&mut ui, vec![Ui::press(b, true)], &mut got);
        run(&mut ui, vec![Ui::press(b, false)], &mut got);
        run(&mut ui, vec![], &mut got);
        run(&mut ui, vec![egui::Event::Text("keys 4".into())], &mut got);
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
        assert_eq!(
            got,
            Some(Picked::Pick(
                entries.iter().position(|e| e.label == "Keys 4").unwrap()
            ))
        );
    }
}
