// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Edit > Keyboard Shortcuts: presets (built-in sets, read-only, and the
//! user's own, with Save As and Delete), a picture of the keyboard showing
//! which keys are taken (click a key to see every command on it with any
//! modifier; drag a command onto a key to give it that key), the list of
//! commands to search and rebind, Undo, Clear, and Copy to Clipboard. A
//! key that is already taken asks whether to move it.

use egui::{vec2, Color32, Key, RichText, Sense};

use crate::i18n::tr;
use crate::keymap::{Binding, Cmd, KeySet, Keymap};
use crate::theme::{c, ca, Theme};

/// A key already in use, waiting for Yes (move it) or No.
struct Pending {
    cmd: Cmd,
    slot: usize,
    b: Binding,
    others: Vec<Cmd>,
}

/// A command being dragged onto the keyboard.
#[derive(Clone, Copy)]
struct DragCmd(Cmd);

#[derive(Default)]
pub struct ShortcutsUi {
    pub open: bool,
    search: String,
    /// Waiting for a key for (command, binding slot).
    pub capture: Option<(Cmd, usize)>,
    pending: Option<Pending>,
    /// The key picked on the keyboard picture.
    picked: Option<Key>,
    /// The modifiers the picture shows (added to any held down).
    show_ctrl: bool,
    show_alt: bool,
    show_shift: bool,
    /// Only the commands whose keys clash.
    only_clashes: bool,
    /// The keys before each change made in this window, for Undo.
    undo: Vec<Keymap>,
    /// Save As: the name being typed.
    save_as: Option<String>,
    /// Asking before a preset is deleted.
    delete_ask: Option<String>,
    show_keyboard: Option<bool>,
}

/// One key cap: its label, the key, and its width in key units.
type Cap = (&'static str, Option<Key>, f32);

fn rows() -> Vec<Vec<Cap>> {
    use Key as K;
    let k = |l, key| (l, Some(key), 1.0);
    vec![
        vec![
            k("Esc", K::Escape),
            ("", None, 0.5),
            k("F1", K::F1),
            k("F2", K::F2),
            k("F3", K::F3),
            k("F4", K::F4),
            ("", None, 0.5),
            k("F5", K::F5),
            k("F6", K::F6),
            k("F7", K::F7),
            k("F8", K::F8),
            ("", None, 0.5),
            k("F9", K::F9),
            k("F10", K::F10),
            k("F11", K::F11),
            k("F12", K::F12),
        ],
        vec![
            k("`", K::Backtick),
            k("1", K::Num1),
            k("2", K::Num2),
            k("3", K::Num3),
            k("4", K::Num4),
            k("5", K::Num5),
            k("6", K::Num6),
            k("7", K::Num7),
            k("8", K::Num8),
            k("9", K::Num9),
            k("0", K::Num0),
            k("-", K::Minus),
            k("=", K::Equals),
            ("Backspace", Some(K::Backspace), 2.0),
        ],
        vec![
            ("Tab", Some(K::Tab), 1.5),
            k("Q", K::Q),
            k("W", K::W),
            k("E", K::E),
            k("R", K::R),
            k("T", K::T),
            k("Y", K::Y),
            k("U", K::U),
            k("I", K::I),
            k("O", K::O),
            k("P", K::P),
            k("[", K::OpenBracket),
            k("]", K::CloseBracket),
            ("\\", Some(K::Backslash), 1.5),
        ],
        vec![
            ("", None, 1.75),
            k("A", K::A),
            k("S", K::S),
            k("D", K::D),
            k("F", K::F),
            k("G", K::G),
            k("H", K::H),
            k("J", K::J),
            k("K", K::K),
            k("L", K::L),
            k(";", K::Semicolon),
            k("'", K::Quote),
            ("Enter", Some(K::Enter), 2.25),
        ],
        vec![
            ("", None, 2.25),
            k("Z", K::Z),
            k("X", K::X),
            k("C", K::C),
            k("V", K::V),
            k("B", K::B),
            k("N", K::N),
            k("M", K::M),
            k(",", K::Comma),
            k(".", K::Period),
            k("/", K::Slash),
        ],
        vec![("", None, 3.75), ("Space", Some(K::Space), 6.25)],
    ]
}

/// The navigation keys beside the main block.
fn nav() -> Vec<Vec<Cap>> {
    use Key as K;
    let k = |l, key| (l, Some(key), 1.0);
    vec![
        vec![],
        vec![k("Ins", K::Insert), k("Home", K::Home), k("PgUp", K::PageUp)],
        vec![k("Del", K::Delete), k("End", K::End), k("PgDn", K::PageDown)],
        vec![],
        vec![("", None, 1.0), k("↑", K::ArrowUp)],
        vec![k("←", K::ArrowLeft), k("↓", K::ArrowDown), k("→", K::ArrowRight)],
    ]
}

/// The key cap a binding sits on, and whether it needs Shift there
/// (`|` is Shift+\ and so on).
pub fn cap_of(b: Binding) -> Binding {
    let (key, shift) = match b.key {
        Key::Pipe => (Key::Backslash, true),
        Key::Plus => (Key::Equals, true),
        Key::Colon => (Key::Semicolon, true),
        Key::Questionmark => (Key::Slash, true),
        k => (k, false),
    };
    Binding {
        key,
        shift: b.shift || shift,
        ..b
    }
}

/// The commands on a key cap, with every modifier.
fn on_cap(km: &Keymap, key: Key) -> Vec<(Binding, Cmd)> {
    let mut v: Vec<(Binding, Cmd)> = Cmd::ALL
        .iter()
        .flat_map(|&c| km.get(c).iter().map(move |b| (*b, c)))
        .filter(|(b, _)| cap_of(*b).key == key)
        .collect();
    v.sort_by_key(|(b, _)| {
        let b = cap_of(*b);
        (b.ctrl as u8 + b.alt as u8 + b.shift as u8, b.ctrl, b.alt, b.shift)
    });
    v
}

fn mods_text(b: Binding) -> String {
    let s = cap_of(b).to_string();
    match s.rfind('+') {
        Some(i) if i + 1 < s.len() => s[..=i].trim_end_matches('+').to_string(),
        _ => String::new(),
    }
}

impl ShortcutsUi {
    /// Notes the keys as they were, before a change.
    fn remember(&mut self, km: &Keymap) {
        self.undo.push(km.clone());
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
    }

    /// Gives `cmd` the key, or asks first when another command has it.
    fn assign(&mut self, km: &mut Keymap, cmd: Cmd, slot: usize, b: Binding) -> bool {
        let others = km.clashes(cmd, b);
        if km.get(cmd).get(slot) == Some(&b) {
            return false;
        }
        if others.is_empty() {
            self.remember(km);
            km.set(cmd, slot, b);
            true
        } else {
            self.pending = Some(Pending {
                cmd,
                slot,
                b,
                others,
            });
            false
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, km: &mut Keymap, th: &Theme) {
        if !self.open {
            self.capture = None;
            self.pending = None;
            self.undo.clear();
            return;
        }
        let mut changed = false;
        // Take the key for a binding being set before any widget sees it.
        if let Some((cmd, slot)) = self.capture {
            let got = ctx.input_mut(|i| {
                let mut got = None;
                i.events.retain(|e| match e {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } if got.is_none() => {
                        got = Some(Binding::from_event(*key, *modifiers));
                        false
                    }
                    egui::Event::Key { .. } | egui::Event::Text(_) => false,
                    _ => true,
                });
                got
            });
            if let Some(b) = got {
                self.capture = None;
                changed |= self.assign(km, cmd, slot, b);
            }
        }
        let mut open = true;
        let held = ctx.input(|i| i.modifiers);
        crate::ui::popup(ctx, egui::Id::new(("af2-popup", "shortcuts_ui.rs", 1)), tr("Keyboard Shortcuts"))
            .id(egui::Id::new("af2-keyboard-shortcuts"))
            .open(&mut open)
            .collapsible(false)
            .default_size(vec2(820.0, 700.0))
            .show(ctx, |ui| {
                changed |= self.presets_row(ui, km, th);
                ui.add_space(4.0);
                let show_kb = *self.show_keyboard.get_or_insert(true);
                let hdr = egui::CollapsingHeader::new(tr("Keyboard Layout"))
                    .id_salt("af2-keys-kb")
                    .open(Some(show_kb))
                    .show(ui, |ui| {
                        changed |= self.keyboard(ui, km, th, held);
                    });
                if hdr.header_response.clicked() {
                    self.show_keyboard = Some(!show_kb);
                }
                hairline(ui, th);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(tr("Search")).color(c(th.text_dim)));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.search)
                            .hint_text(tr("a command or a key"))
                            .desired_width(ui.available_width() - 140.0),
                    );
                    ui.toggle_value(&mut self.only_clashes, tr("Clashes only"));
                });
                note(ui, th, "Click a key to change it, then press the new combination. + adds another key; right-click a key to remove it. Drag a command's name onto the keyboard to give it that key (hold Ctrl, Alt or Shift as you drop to add them).");
                egui::TopBottomPanel::bottom("keys-foot")
                    .frame(egui::Frame::none().inner_margin(egui::Margin::symmetric(0.0, 6.0)))
                    .show_separator_line(false)
                    .show_inside(ui, |ui| {
                        changed |= self.footer(ui, km, th);
                    });
                egui::ScrollArea::vertical()
                    .id_salt("af2-keys-list")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        changed |= self.list(ui, km, th);
                    });
            });
        if changed {
            km.save();
        }
        if !open {
            self.open = false;
        }
        if !self.open {
            self.capture = None;
            self.pending = None;
            self.undo.clear();
        }
    }

    /// The preset menu, Save As and Delete.
    fn presets_row(&mut self, ui: &mut egui::Ui, km: &mut Keymap, th: &Theme) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Keyboard Layout Preset")).color(c(th.text_dim)));
            let shown = if km.is_custom() {
                format!("{} ({})", tr(&km.preset), tr("Custom"))
            } else {
                tr(&km.preset).to_string()
            };
            let users = Keymap::user_presets();
            let mut pick: Option<String> = None;
            egui::ComboBox::from_id_salt("af2-key-preset")
                .selected_text(shown)
                .width(240.0)
                .show_ui(ui, |ui| {
                    for s in KeySet::ALL {
                        let label = format!("{} ({})", tr(s.name()), tr("read only"));
                        if ui.selectable_label(km.preset == s.name(), label).clicked() {
                            pick = Some(s.name().to_string());
                        }
                    }
                    if !users.is_empty() {
                        ui.separator();
                    }
                    for u in &users {
                        if ui.selectable_label(&km.preset == u, u).clicked() {
                            pick = Some(u.clone());
                        }
                    }
                });
            if let Some(p) = pick {
                if p != km.preset || km.is_custom() {
                    self.remember(km);
                    if km.choose(&p) {
                        changed = true;
                    } else {
                        self.undo.pop();
                    }
                }
            }
            if ui
                .button(tr("Save As..."))
                .on_hover_text(tr("Keep these keys as a preset of your own"))
                .clicked()
            {
                let builtin = KeySet::ALL.iter().any(|s| s.name() == km.preset);
                self.save_as = Some(if builtin { String::new() } else { km.preset.clone() });
            }
            let deletable = users.contains(&km.preset);
            if ui
                .add_enabled(deletable, egui::Button::new(tr("Delete")))
                .on_hover_text(tr("Delete this preset (the built-in ones stay)"))
                .on_disabled_hover_text(tr("The built-in presets can't be deleted"))
                .clicked()
            {
                self.delete_ask = Some(km.preset.clone());
            }
        });
        if let Some(name) = &mut self.save_as {
            let mut done = None;
            ui.horizontal(|ui| {
                ui.label(tr("Preset name"));
                let r = ui.add(egui::TextEdit::singleline(name).desired_width(200.0));
                r.request_focus();
                let ok = !name.trim().is_empty()
                    && !KeySet::ALL.iter().any(|s| s.name() == name.trim());
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if ui.add_enabled(ok, egui::Button::new(tr("Save"))).clicked() || (ok && enter) {
                    done = Some(true);
                }
                if ui.button(tr("Cancel")).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    done = Some(false);
                }
                if Keymap::user_presets().iter().any(|u| u == name.trim()) {
                    ui.label(RichText::new(tr("Replaces the preset of that name")).color(c(th.accent_alt)));
                }
            });
            match done {
                Some(true) => {
                    let n = name.trim().to_string();
                    if km.save_as(&n).is_ok() {
                        changed = true;
                    }
                    self.save_as = None;
                }
                Some(false) => self.save_as = None,
                None => {}
            }
        }
        if let Some(name) = self.delete_ask.clone() {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr!("Delete the preset \u{201c}{0}\u{201d}?", name))
                        .color(c(th.accent_alt)),
                );
                if ui.button(tr("Delete")).clicked() {
                    km.delete_preset(&name);
                    self.delete_ask = None;
                    changed = true;
                }
                if ui.button(tr("Cancel")).clicked() {
                    self.delete_ask = None;
                }
            });
        }
        changed
    }

    /// The keyboard picture and, for a picked key, its commands.
    fn keyboard(&mut self, ui: &mut egui::Ui, km: &mut Keymap, th: &Theme, held: egui::Modifiers) -> bool {
        let mut changed = false;
        let ctrl = self.show_ctrl || held.command || held.ctrl;
        let alt = self.show_alt || held.alt;
        let shift = self.show_shift || held.shift;
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Show keys with")).color(c(th.text_dim)));
            let ctrl_name = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
            ui.toggle_value(&mut self.show_ctrl, ctrl_name);
            ui.toggle_value(&mut self.show_alt, "Alt");
            ui.toggle_value(&mut self.show_shift, "Shift");
            ui.label(
                RichText::new(tr("(or hold them down)"))
                    .size(11.0)
                    .color(c(th.text_dim)),
            );
        });
        let layer = |b: Binding| {
            let b = cap_of(b);
            b.ctrl == ctrl && b.alt == alt && b.shift == shift
        };
        let unit = ((ui.available_width() - 20.0) / 19.5).clamp(22.0, 40.0);
        let gap = 3.0;
        let dragging = egui::DragAndDrop::payload::<DragCmd>(ui.ctx());
        let mut dropped: Option<(Cmd, Key)> = None;
        let origin = ui.cursor().min;
        let mut draw = |ui: &mut egui::Ui, x0: f32, rows: Vec<Vec<Cap>>| {
            let mut y = origin.y;
            for row in rows {
                let mut x = origin.x + x0;
                for (label, key, w) in row {
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(x, y),
                        vec2(w * unit - gap, unit - gap),
                    );
                    x += w * unit;
                    let Some(key) = key else { continue };
                    let here = on_cap(km, key);
                    let now: Vec<Cmd> = here.iter().filter(|(b, _)| layer(*b)).map(|(_, c)| *c).collect();
                    let resp = ui.interact(rect, ui.id().with(("cap", label)), Sense::click());
                    let hovered = resp.hovered() || resp.contains_pointer();
                    let picked = self.picked == Some(key);
                    let clash = now.len() > 1;
                    let fill = if !now.is_empty() {
                        if clash { ca(th.accent_alt, 200) } else { ca(th.accent, 200) }
                    } else {
                        ca(th.text_dim, if hovered { 60 } else { 28 })
                    };
                    let p = ui.painter();
                    p.rect_filled(rect, 4.0, fill);
                    if picked || (dragging.is_some() && hovered) {
                        p.rect_stroke(rect, 4.0, egui::Stroke::new(2.0_f32, c(th.text)));
                    } else if !here.is_empty() && now.is_empty() {
                        // Taken with other modifiers: an accent outline.
                        p.rect_stroke(rect, 4.0, egui::Stroke::new(1.5_f32, ca(th.accent, 200)));
                    } else if now.is_empty() {
                        p.rect_stroke(rect, 4.0, egui::Stroke::new(1.0_f32, ca(th.text_dim, 120)));
                    }
                    let tcol: Color32 = if now.is_empty() { c(th.text) } else { th.on_accent() };
                    p.text(
                        rect.left_top() + vec2(4.0, 2.0),
                        egui::Align2::LEFT_TOP,
                        label,
                        egui::FontId::proportional(10.5),
                        tcol,
                    );
                    if let Some(first) = now.first() {
                        p.text(
                            rect.left_bottom() + vec2(3.0, -2.0),
                            egui::Align2::LEFT_BOTTOM,
                            short(tr(first.label()), w * unit - gap - 6.0),
                            egui::FontId::proportional(8.5),
                            tcol,
                        );
                    }
                    let resp = if now.is_empty() {
                        resp
                    } else {
                        let names: Vec<&str> = now.iter().map(|c| tr(c.label())).collect();
                        resp.on_hover_text(names.join("\n"))
                    };
                    if resp.clicked() {
                        self.picked = if picked { None } else { Some(key) };
                    }
                    if dragging.is_some() && hovered && ui.input(|i| i.pointer.any_released()) {
                        if let Some(d) = egui::DragAndDrop::take_payload::<DragCmd>(ui.ctx()) {
                            dropped = Some((d.0, key));
                        }
                    }
                }
                y += unit;
            }
        };
        draw(ui, 0.0, rows());
        draw(ui, 15.5 * unit, nav());
        ui.allocate_space(vec2(19.0 * unit, 6.0 * unit));
        if let Some((cmd, key)) = dropped {
            let b = Binding {
                ctrl,
                alt,
                shift,
                key,
            };
            let slot = km.get(cmd).len();
            changed |= self.assign(km, cmd, slot, b);
            self.picked = Some(key);
        }
        // The picked key's commands with every modifier.
        if let Some(key) = self.picked {
            let here = on_cap(km, key);
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(tr!("On {0}:", key.name())).strong());
                if here.is_empty() {
                    ui.label(RichText::new(tr("nothing yet")).color(c(th.text_dim)));
                }
            });
            let mut take: Option<(Cmd, Binding)> = None;
            for (b, cmd) in &here {
                ui.horizontal(|ui| {
                    let m = mods_text(*b);
                    ui.add_sized(
                        vec2(120.0, 18.0),
                        egui::Label::new(
                            RichText::new(if m.is_empty() { tr("(no modifier)").to_string() } else { m })
                                .monospace()
                                .color(c(th.text_dim)),
                        ),
                    );
                    ui.label(tr(cmd.label()));
                    if ui.small_button("×").on_hover_text(tr("Remove this key from the command")).clicked() {
                        take = Some((*cmd, *b));
                    }
                });
            }
            if let Some((cmd, b)) = take {
                if let Some(slot) = km.get(cmd).iter().position(|x| *x == b) {
                    self.remember(km);
                    km.remove(cmd, slot);
                    changed = true;
                }
            }
        }
        changed
    }

    /// The commands, by group.
    fn list(&mut self, ui: &mut egui::Ui, km: &mut Keymap, th: &Theme) -> bool {
        let mut changed = false;
        let q = self.search.trim().to_lowercase();
        let mut last_group = "";
        for &cmd in Cmd::ALL {
            let keys: Vec<Binding> = km.get(cmd).to_vec();
            if self.only_clashes && keys.iter().all(|b| km.clashes(cmd, *b).is_empty()) {
                continue;
            }
            if !q.is_empty() {
                let hay = format!(
                    "{} {} {} {} {}",
                    cmd.label(),
                    tr(cmd.label()),
                    cmd.group(),
                    tr(cmd.group()),
                    keys.iter().map(|b| b.to_string()).collect::<Vec<_>>().join(" ")
                )
                .to_lowercase();
                if !hay.contains(&q) {
                    continue;
                }
            }
            if cmd.group() != last_group {
                last_group = cmd.group();
                ui.add_space(6.0);
                ui.label(
                    RichText::new(tr(last_group).to_uppercase())
                        .size(10.5)
                        .extra_letter_spacing(1.2)
                        .color(c(th.accent)),
                );
            }
            changed |= self.row(ui, km, cmd, &keys, th);
        }
        changed
    }

    /// Undo, Clear, Copy to Clipboard, the clash note and Close; above
    /// them, the question when a key is already taken.
    fn footer(&mut self, ui: &mut egui::Ui, km: &mut Keymap, th: &Theme) -> bool {
        let mut changed = false;
        hairline(ui, th);
        ui.add_space(6.0);
        if let Some(p) = &self.pending {
            let names: Vec<&str> = p.others.iter().map(|c| tr(c.label())).collect();
            let mut answer = None;
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(tr!(
                        "{0} is already used by {1}. Move it to {2}?",
                        p.b,
                        names.join(", "),
                        tr(p.cmd.label())
                    ))
                    .color(c(th.accent_alt)),
                );
                if ui.button(tr("Yes, move it")).clicked() {
                    answer = Some(true);
                }
                if ui.button(tr("No")).clicked() {
                    answer = Some(false);
                }
                if ui
                    .small_button(tr("Go To"))
                    .on_hover_text(tr("Show the command that has this key"))
                    .clicked()
                {
                    self.search = p.b.to_string();
                    self.only_clashes = false;
                }
            });
            if let Some(yes) = answer {
                let p = self.pending.take().expect("pending");
                if yes {
                    self.remember(km);
                    km.transfer(p.cmd, p.slot, p.b);
                    changed = true;
                }
            }
            ui.add_space(4.0);
        }
        let conflicts = km.conflicts();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!self.undo.is_empty(), egui::Button::new(tr("Undo")))
                .on_hover_text(tr("Take back the last change made here"))
                .clicked()
            {
                if let Some(prev) = self.undo.pop() {
                    *km = prev;
                    changed = true;
                }
            }
            let picked = self.picked;
            let clear_tip = match picked {
                Some(k) => tr!("Take {0} off every command, with any modifier", k.name()),
                None => tr("Pick a key on the keyboard first").to_string(),
            };
            if ui
                .add_enabled(
                    picked.is_some_and(|k| !on_cap(km, k).is_empty()),
                    egui::Button::new(tr("Clear")),
                )
                .on_hover_text(clear_tip.clone())
                .on_disabled_hover_text(clear_tip)
                .clicked()
            {
                if let Some(k) = picked {
                    self.remember(km);
                    for (b, _) in on_cap(km, k) {
                        km.clear_binding(b);
                    }
                    changed = true;
                }
            }
            if ui
                .add_enabled(km.is_custom(), egui::Button::new(tr("Reset to Preset")))
                .on_hover_text(tr("Every key back to the chosen preset's"))
                .clicked()
            {
                self.remember(km);
                km.reset_all();
                self.capture = None;
                changed = true;
            }
            if ui
                .button(tr("Copy to Clipboard"))
                .on_hover_text(tr("Every command and its keys, as text"))
                .clicked()
            {
                let text = km.listing(|s| tr(s).to_string());
                ui.ctx().copy_text(text);
            }
            if !conflicts.is_empty() {
                let text = if conflicts.len() == 1 {
                    tr("1 key used twice").to_string()
                } else {
                    tr!("{0} keys used twice", conflicts.len())
                };
                if ui
                    .link(RichText::new(text).color(c(th.accent_alt)))
                    .on_hover_text(tr("Show only the commands whose keys clash"))
                    .clicked()
                {
                    self.only_clashes = true;
                    self.search.clear();
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(tr("Close")).clicked() {
                    self.open = false;
                }
            });
        });
        changed
    }

    /// One command's row; true when its keys changed.
    fn row(&mut self, ui: &mut egui::Ui, km: &mut Keymap, cmd: Cmd, keys: &[Binding], th: &Theme) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            let name = ui
                .dnd_drag_source(egui::Id::new(("af2-key-cmd", cmd)), DragCmd(cmd), |ui| {
                    ui.allocate_ui_with_layout(
                        vec2(230.0, 20.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(230.0);
                            ui.add(
                                egui::Label::new(RichText::new(tr(cmd.label())).color(c(th.text)))
                                    .truncate()
                                    .selectable(false),
                            );
                        },
                    );
                })
                .response;
            name.on_hover_text(tr("Drag onto the keyboard to give it that key"));
            let mut remove = None;
            for (slot, b) in keys.iter().enumerate() {
                if self.capture == Some((cmd, slot)) {
                    waiting(ui, th);
                    continue;
                }
                let clash = km.clashes(cmd, *b);
                let col: Color32 = if clash.is_empty() { c(th.text) } else { c(th.accent_alt) };
                let mut r = ui
                    .add(egui::Button::new(RichText::new(b.to_string()).monospace().color(col)))
                    .on_hover_text(tr("Click to change; right-click to remove"));
                if !clash.is_empty() {
                    let names: Vec<&str> = clash.iter().map(|c| tr(c.label())).collect();
                    r = r.on_hover_text(tr!("Also runs: {0}", names.join(", ")));
                }
                if r.clicked() {
                    r.surrender_focus();
                    self.capture = Some((cmd, slot));
                    self.pending = None;
                }
                if r.secondary_clicked() {
                    remove = Some(slot);
                }
            }
            if self.capture == Some((cmd, keys.len())) {
                waiting(ui, th);
            } else if ui.small_button("+").on_hover_text(tr("Add another key")).clicked() {
                self.capture = Some((cmd, keys.len()));
                self.pending = None;
            }
            if self.capture.is_some_and(|(c, _)| c == cmd) {
                if ui.small_button(tr("Cancel")).clicked() {
                    self.capture = None;
                }
            } else if keys != km.preset_keys(cmd)
                && ui
                    .small_button("↺")
                    .on_hover_text(tr("Back to this command's keys in the preset"))
                    .clicked()
            {
                self.remember(km);
                km.reset(cmd);
                changed = true;
            }
            if let Some(s) = remove {
                self.remember(km);
                km.remove(cmd, s);
                changed = true;
            }
        });
        changed
    }
}

/// Cuts a command name to fit on a key cap.
fn short(s: &str, width: f32) -> String {
    let max = (width / 5.0).max(3.0) as usize;
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

fn waiting(ui: &mut egui::Ui, th: &Theme) {
    ui.add(egui::Button::new(RichText::new(tr("Press keys...")).color(th.on_accent())).fill(c(th.accent)));
}

fn hairline(ui: &mut egui::Ui, th: &Theme) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, ca(th.border, 170));
}

fn note(ui: &mut egui::Ui, th: &Theme, text: &str) {
    ui.add(egui::Label::new(RichText::new(tr(text)).size(11.0).color(c(th.text_dim))).wrap());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shifted_symbol_keys_sit_on_their_caps() {
        let pipe = Binding::plain(Key::Pipe);
        let b = cap_of(pipe);
        assert_eq!(b.key, Key::Backslash);
        assert!(b.shift);
        // Every key a default uses is on the picture.
        let mut caps: Vec<Key> = rows().into_iter().chain(nav()).flatten().filter_map(|c| c.1).collect();
        caps.sort_by_key(|k| k.name());
        for set in KeySet::ALL {
            for &cmd in Cmd::ALL {
                for b in set.keys(cmd) {
                    let k = cap_of(b).key;
                    assert!(caps.contains(&k), "{:?} {} has no key cap", set, b);
                }
            }
        }
    }
}
