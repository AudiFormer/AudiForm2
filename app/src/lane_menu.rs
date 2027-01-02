// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The Multitrack's right-click menus: on empty track space, on a clip
//! (then the track's own items), and on a clip's fade handle.

use af2_core::{ClipId, Send, TrackId, TrackKind};
use egui::RichText;

use crate::i18n::tr;
use crate::state::State;

/// Where the menu was opened.
#[derive(Debug, Clone, Copy, Default)]
pub struct MenuAt {
    /// Timeline time under the pointer.
    pub t: f64,
    pub track: Option<usize>,
    pub clip: Option<ClipId>,
    /// On a fade handle: the clip, and true for the fade in.
    pub fade: Option<(ClipId, bool)>,
    /// Clicked in the lower half of the track (new tracks go below it).
    pub below: bool,
}

const SOON: &str = "Coming soon";

fn soon(ui: &mut egui::Ui, label: &str) {
    ui.add_enabled(false, egui::Button::new(label))
        .on_disabled_hover_text(SOON);
}

/// What the stereo items say after their name: why they are off (no
/// stereo clip), or, on a track mixing mono and stereo clips, that only
/// the stereo ones change.
pub(crate) fn stereo_note(stereo: usize, all: usize) -> String {
    match (stereo, all) {
        (0, 0) => " \u{2014} needs a stereo clip (the track is empty)".into(),
        (0, _) => " \u{2014} needs a stereo clip (these are mono)".into(),
        (s, a) if s < a => format!(" ({s} of {a} clips are stereo)"),
        _ => String::new(),
    }
}

/// Swap Stereo Channels and Split Stereo to Center Mono for a track's
/// stereo clips: their Source Channels change, the audio is not rewritten.
/// With no stereo clip they are greyed out and say why in their own text;
/// with mono and stereo clips mixed they change the stereo ones (and say
/// how many).
fn stereo_items(ui: &mut egui::Ui, st: &mut State, track: af2_core::TrackId) {
    let n = stereo_clips(&st.session, track);
    let all = st
        .session
        .tracks
        .iter()
        .find(|t| t.id == track)
        .map_or(0, |t| t.clips.len());
    let has = n > 0;
    let note = stereo_note(n, all);
    let why = "Recorded from one input or imported mono: there is no left and right to swap or split. The Mono button's menu (right-click Mo) folds a track to mono.";
    if ui
        .add_enabled(
            has,
            egui::Button::new(format!("Swap Stereo Channels{note}")),
        )
        .on_hover_text(tr(
            "Left plays right and right plays left (Source Channels; no audio is rewritten)",
        ))
        .on_disabled_hover_text(why)
        .clicked()
    {
        edit(st, "Swap stereo channels", |s| set_stereo(s, track, true));
        ui.close_menu();
    }
    if ui
        .add_enabled(has, egui::Button::new(format!("Split Stereo to Center Mono{note}")))
        .on_hover_text(tr("Both sides play half of each channel, in the middle (Source Channels; no audio is rewritten)"))
        .on_disabled_hover_text(why)
        .clicked()
    {
        edit(st, "Split stereo to center mono", |s| set_stereo(s, track, false));
        ui.close_menu();
    }
}

/// How many of the track's clips play a two-channel file.
fn stereo_clips(s: &af2_core::Session, track: af2_core::TrackId) -> usize {
    s.tracks.iter().find(|t| t.id == track).map_or(0, |t| {
        t.clips
            .iter()
            .filter(|c| s.media(c.media).is_some_and(|m| m.channels == 2))
            .count()
    })
}

/// Sets the Source Channels of the track's stereo clips: swapped, or both
/// channels at half to both sides. False when nothing changed.
fn set_stereo(s: &mut af2_core::Session, track: af2_core::TrackId, swap: bool) -> bool {
    use af2_core::session::ChannelSend;
    let map = if swap {
        vec![
            ChannelSend {
                left: 0.0,
                right: 1.0,
            },
            ChannelSend {
                left: 1.0,
                right: 0.0,
            },
        ]
    } else {
        vec![
            ChannelSend {
                left: 0.5,
                right: 0.5
            };
            2
        ]
    };
    let stereo: Vec<bool> = match s.tracks.iter().find(|t| t.id == track) {
        Some(t) => t
            .clips
            .iter()
            .map(|c| s.media(c.media).is_some_and(|m| m.channels == 2))
            .collect(),
        None => return false,
    };
    let Some(t) = s.tracks.iter_mut().find(|t| t.id == track) else {
        return false;
    };
    let mut changed = false;
    for (c, two) in t.clips.iter_mut().zip(stereo) {
        if two && c.props.channel_map.as_ref() != Some(&map) {
            c.props.channel_map = Some(map.clone());
            changed = true;
        }
    }
    changed
}

/// One undoable edit from a menu item.
pub fn edit(st: &mut State, label: &str, f: impl FnOnce(&mut af2_core::Session) -> bool) {
    let before = st.session.clone();
    if f(&mut st.session) {
        st.session_version += 1;
        st.commit_session(label, before);
    }
}

pub fn show(ui: &mut egui::Ui, st: &mut State, at: MenuAt) {
    ui.set_min_width(220.0);
    if let Some((clip, fade_in)) = at.fade {
        fade_menu(ui, st, clip, fade_in);
        return;
    }
    if let Some(clip) = at.clip {
        clip_items(ui, st, clip);
        ui.separator();
        if let Some(ti) = at.track {
            track_items(ui, st, ti, at.below);
        }
        return;
    }
    empty_items(ui, st, at);
    // On a track (its header or empty lane): the track's own commands too,
    // Swap Stereo and the rest, not only from a clip.
    if let Some(ti) = at.track {
        ui.separator();
        track_items(ui, st, ti, at.below);
    }
}

/// The menu a right-click on track `ti`'s header opens: the track's own
/// commands (Swap Stereo and Split Stereo to Center Mono for audio, Pre-
/// render, routing, automation and the rest). `r` is the part of the header
/// clicked and `head` the whole header: a click in its upper half puts new
/// tracks above the track, in its lower half below it.
pub fn header_menu(r: &egui::Response, st: &mut State, ti: usize, head: egui::Rect) {
    // The click picks the side; the open menu keeps it as the pointer moves.
    let side = r.id.with("new-track-below");
    if r.secondary_clicked() {
        if let Some(p) = r.interact_pointer_pos() {
            r.ctx
                .data_mut(|d| d.insert_temp(side, p.y > head.center().y));
        }
    }
    r.context_menu(|ui| {
        let below = ui.data(|d| d.get_temp(side)).unwrap_or(true);
        ui.set_min_width(220.0);
        track_items(ui, st, ti, below);
    });
}

fn fade_menu(ui: &mut egui::Ui, st: &mut State, clip: ClipId, fade_in: bool) {
    let Some((ti, ci)) = st.session.find_clip(clip) else {
        return;
    };
    let crate::overlap::FadeLook { skew, bell } =
        crate::overlap::FadeLook::of(&st.session.tracks[ti].clips[ci], fade_in);
    // A shape (and, with Link crossfades on, the partner's mirrored
    // shape), as one undoable step. With several clips selected, every
    // selected clip that has this fade takes the shape too.
    let linked = st.prefs.link_crossfades;
    let sel = crate::clip_ops::selected(st);
    let clips: Vec<ClipId> = if sel.len() > 1 && sel.contains(&clip) {
        sel
    } else {
        vec![clip]
    };
    let shape = |st: &mut State, look: crate::overlap::FadeLook| {
        edit(st, "Fade", |s| {
            let mut any = false;
            for &id in &clips {
                let Some((ti, ci)) = s.find_clip(id) else {
                    continue;
                };
                let c = &s.tracks[ti].clips[ci];
                let has = if fade_in { c.fade_in > 0.0 } else { c.fade_out > 0.0 };
                if !has && id != clip {
                    continue;
                }
                crate::overlap::link_fade(&mut s.tracks[ti].clips, id, fade_in, look, linked);
                any = true;
            }
            any
        })
    };
    let remove = |st: &mut State| {
        edit(st, "Fade", |s| {
            let Some((ti, ci)) = s.find_clip(clip) else {
                return false;
            };
            let c = &mut s.tracks[ti].clips[ci];
            if fade_in {
                c.fade_in = 0.0;
            } else {
                c.fade_out = 0.0;
            }
            true
        })
    };
    use crate::overlap::FadeLook;
    if ui.radio(skew == 0.0 && !bell, tr("Straight")).clicked() {
        shape(
            st,
            FadeLook {
                skew: 0.0,
                bell: false,
            },
        );
        ui.close_menu();
    }
    if ui.radio(skew != 0.0 && !bell, tr("Curve")).clicked() {
        let skew = if skew == 0.0 { 50.0 } else { skew };
        shape(st, FadeLook { skew, bell: false });
        ui.close_menu();
    }
    if ui
        .radio(bell, tr("Bell (S-curve)"))
        .on_hover_text(tr(
            "Gentle at both ends; drag the handle up or down to lean it",
        ))
        .clicked()
    {
        shape(st, FadeLook { skew, bell: true });
        ui.close_menu();
    }
    ui.add_enabled(false, egui::Button::new(format!("Skew: {skew:+.0}")))
        .on_disabled_hover_text(tr("Drag the fade handle up or down to bend the curve"));
    if ui.button(tr("Reset Skew")).clicked() {
        shape(st, FadeLook { skew: 0.0, bell });
        ui.close_menu();
    }
    ui.separator();
    let label = if fade_in {
        "Remove Fade In"
    } else {
        "Remove Fade Out"
    };
    if ui.button(label).clicked() {
        remove(st);
        ui.close_menu();
    }
}

fn clip_items(ui: &mut egui::Ui, st: &mut State, clip: ClipId) {
    let Some((ti, ci)) = st.session.find_clip(clip) else {
        return;
    };
    let c = st.session.tracks[ti].clips[ci].clone();
    if st.session.linked.contains_key(&c.media) {
        if ui
            .button(tr("Open Session"))
            .on_hover_text(tr(
                "The session this clip stands in for; saving it updates the clip",
            ))
            .clicked()
        {
            crate::linked::open(st, c.media);
            ui.close_menu();
        }
        if ui
            .button(tr("Render Session Again"))
            .on_hover_text(tr("Renders that session's mix now (as it is here when it's open, unsaved edits included)"))
            .clicked()
        {
            crate::linked::render_again(st, c.media);
            ui.close_menu();
        }
        ui.separator();
    }
    let cursor = st.session_cursor;
    let under = cursor > c.start && cursor < c.end();
    if ui
        .add_enabled(under, egui::Button::new(tr("Split at Playhead")))
        .clicked()
    {
        edit(st, "Split", |s| s.split_clip(clip, cursor).is_some());
        ui.close_menu();
    }
    if ui
        .add_enabled(under, egui::Button::new(tr("Trim Start to Playhead")))
        .clicked()
    {
        edit(st, "Trim", |s| s.trim_start_to(clip, cursor));
        ui.close_menu();
    }
    if ui
        .add_enabled(under, egui::Button::new(tr("Trim End to Playhead")))
        .clicked()
    {
        edit(st, "Trim", |s| s.trim_end_to(clip, cursor));
        ui.close_menu();
    }
    ui.separator();
    let toggle = |st: &mut State, label: &str, f: fn(&mut af2_core::Clip)| {
        edit(st, label, |s| {
            let Some((ti, ci)) = s.find_clip(clip) else {
                return false;
            };
            f(&mut s.tracks[ti].clips[ci]);
            true
        });
    };
    if ui
        .button(if c.muted { "Unmute Clip" } else { "Mute Clip" })
        .clicked()
    {
        toggle(st, "Mute clip", |c| c.muted = !c.muted);
        ui.close_menu();
    }
    if ui
        .button(if c.props.locked {
            "Unlock Position"
        } else {
            "Lock Position"
        })
        .clicked()
    {
        toggle(st, "Lock clip", |c| c.props.locked = !c.props.locked);
        ui.close_menu();
    }
    let two = crate::clip_ops::selected(st);
    if two.len() == 2 && two.contains(&clip) && two.iter().all(|&c| st.session.find_clip(c).is_some()) {
        if ui
            .button(tr("Sync Recordings..."))
            .on_hover_text(tr("Two versions of one recording, from different tapes: makes a copy of one that keeps in step with the other"))
            .clicked()
        {
            crate::sync_recordings::open(st);
            ui.close_menu();
        }
    }
    if ui.button(tr("Clip Properties...")).clicked() {
        st.selected_clip = Some(clip);
        st.want_properties = true;
        ui.close_menu();
    }
    if ui
        .button(tr("Edit Pitch..."))
        .on_hover_text(tr("Nudge and even out the clip's notes on a piano roll (one voice or instrument at a time)."))
        .clicked()
    {
        crate::pitch_editor::open(st, clip);
        ui.close_menu();
    }
    if ui.button(tr("Clip Effects...")).clicked() {
        st.selected_clip = Some(clip);
        st.rack_tab = crate::rack::RackTab::Clip;
        st.want_effects = true;
        ui.close_menu();
    }
    ui.menu_button(tr("Clip Automation"), |ui| {
        crate::clip_lanes::menu(ui, st, clip)
    });
    ui.separator();
    if ui
        .checkbox(&mut c.props.reversed.clone(), tr("Reverse"))
        .clicked()
    {
        toggle(st, "Reverse clip", |c| c.props.reversed = !c.props.reversed);
        ui.close_menu();
    }
    if ui
        .checkbox(&mut c.props.inverted.clone(), tr("Invert Polarity"))
        .clicked()
    {
        toggle(st, "Invert clip", |c| c.props.inverted = !c.props.inverted);
        ui.close_menu();
    }
    ui.separator();
    if ui.button(tr("Stretch and Pitch...")).clicked() {
        st.selected_clip = Some(clip);
        st.want_properties = true;
        ui.close_menu();
    }
    if ui
        .add_enabled(
            c.props.stretch.is_on(),
            egui::Button::new(tr("Remove Stretch")),
        )
        .clicked()
    {
        edit(st, "Remove stretch", |s| {
            let Some((ti, ci)) = s.find_clip(clip) else {
                return false;
            };
            let c = &mut s.tracks[ti].clips[ci];
            c.length /= c.props.stretch.applied_ratio();
            c.props.stretch = Default::default();
            true
        });
        ui.close_menu();
    }
    let fade_len = (c.length * 0.25).min(1.0);
    if c.fade_in > 0.0 {
        if ui.button(tr("Remove Fade In")).clicked() {
            toggle(st, "Fade in", |c| c.fade_in = 0.0);
            ui.close_menu();
        }
    } else if ui.button(tr("Fade In")).clicked() {
        edit(st, "Fade in", |s| {
            let Some((ti, ci)) = s.find_clip(clip) else {
                return false;
            };
            s.tracks[ti].clips[ci].fade_in = fade_len;
            true
        });
        ui.close_menu();
    }
    if c.fade_out > 0.0 {
        if ui.button(tr("Remove Fade Out")).clicked() {
            toggle(st, "Fade out", |c| c.fade_out = 0.0);
            ui.close_menu();
        }
    } else if ui.button(tr("Fade Out")).clicked() {
        edit(st, "Fade out", |s| {
            let Some((ti, ci)) = s.find_clip(clip) else {
                return false;
            };
            s.tracks[ti].clips[ci].fade_out = fade_len;
            true
        });
        ui.close_menu();
    }
    ui.separator();
    soon(ui, "Group Clips");
    soon(ui, "Separate Stems");
    ui.separator();
    if ui.button(tr("Delete Clip")).clicked() {
        st.selected_clip = Some(clip);
        st.delete_clip();
        ui.close_menu();
    }
    if ui.button(tr("Ripple Delete Clip")).clicked() {
        edit(st, "Ripple delete", |s| {
            crate::overlap::forget_crossfades(s, &[clip]);
            s.ripple_delete_clips(&[clip]);
            true
        });
        st.selected_clip = None;
        ui.close_menu();
    }
}

/// Where an added track goes.
#[derive(Clone, Copy)]
pub(crate) enum Place {
    /// Above or below the track the menu was opened on (by which half
    /// was clicked).
    Track(usize, bool),
    /// Right below the selected track, else at the end (the menu bar).
    Here,
    End,
}

/// Adds a track of `kind` where `at` says.
fn add_at(st: &mut State, kind: TrackKind, at: Place) -> TrackId {
    match at {
        Place::Track(ti, below) => {
            let id = st.add_track_kind(kind);
            // One undo step: the add's snapshot is from before the add.
            st.session.move_track(id, ti + below as usize);
            st.session_version += 1;
            id
        }
        Place::Here => st.add_track_here(kind),
        Place::End => st.add_track_kind(kind),
    }
}

pub(crate) fn add_track_items(ui: &mut egui::Ui, st: &mut State, at: Place) {
    let place = match at {
        Place::Track(_, true) => " Below",
        Place::Track(_, false) => " Above",
        Place::Here | Place::End => "",
    };
    let surround = crate::surround::add_track_label(st);
    for (label, tip, kind, in_3d) in [
        (tr("Add Mono Audio Track"), "", TrackKind::Audio, false),
        (tr("Add Stereo Audio Track"), "", TrackKind::Audio, false),
        (
            surround.as_str(),
            tr("An audio track whose multichannel clips play each channel from its own speaker. Turns 3D Space on if it is off"),
            TrackKind::Audio,
            true,
        ),
        (tr("Add MIDI Track"), "", TrackKind::Midi, false),
        (tr("Add Bus Track"), "", TrackKind::Bus, false),
        (
            tr("Add 3D Bus"),
            tr("A bus with a channel for every speaker: what feeds it keeps its places and speakers, and its effects run on all of them. Turns 3D Space on if it is off"),
            TrackKind::Bus,
            true,
        ),
    ] {
        let mut r = ui.button(format!("{label}{place}"));
        if !tip.is_empty() {
            r = r.on_hover_text(tip);
        }
        if r.clicked() {
            let id = add_at(st, kind, at);
            if in_3d {
                crate::surround::set_up(st, id);
            }
            ui.close_menu();
        }
    }
}

/// A track setting a menu item switches.
type Flag = fn(&mut af2_core::Track) -> &mut bool;

fn track_items(ui: &mut egui::Ui, st: &mut State, ti: usize, below: bool) {
    let Some(t) = st.session.tracks.get(ti).cloned() else {
        return;
    };
    let me = t.id;
    ui.label(RichText::new(&t.name).small().strong());
    if ui.button(tr("Duplicate Track")).clicked() {
        edit(st, "Duplicate track", |s| s.duplicate_track(me).is_some());
        ui.close_menu();
    }
    // The file of the track's first clip with one (the selected clip's,
    // when it is on this track).
    let file = {
        let media = |c: &af2_core::Clip| {
            st.session
                .media
                .iter()
                .find(|m| m.id == c.media)
                .and_then(|m| m.path.clone())
        };
        t.clips
            .iter()
            .find(|c| Some(c.id) == st.selected_clip)
            .and_then(media)
            .or_else(|| t.clips.iter().find_map(media))
    };
    if let Some(p) = file {
        if ui.button(tr("Show in File Manager")).clicked() {
            crate::sessions::reveal(&p);
            ui.close_menu();
        }
    }
    if t.kind != TrackKind::Bus {
        stereo_items(ui, st, me);
    }
    // The header's Mono, for one too small to show it.
    let mut fold = t.mono;
    let no_mono = crate::surround::no_mono(&st.session, &t);
    let r = ui
        .add_enabled(no_mono.is_none(), egui::Checkbox::new(&mut fold, tr("Fold to Mono after Effects")))
        .on_disabled_hover_text(no_mono.unwrap_or_default());
    if r.clicked() {
        edit(st, "Fold to Mono", |s| {
            s.tracks[ti].mono = fold;
            true
        });
        ui.close_menu();
    }
    if t.kind != TrackKind::Bus {
        bounce_items(ui, st, me, tr("Bounce Track to New Track"), true);
    } else if crate::surround::is_3d_bus(&st.session, &t) {
        bounce_items(ui, st, me, tr("Bounce Bus to New Track"), true);
    }
    if ui
        .button(if t.kind == TrackKind::Bus {
            "Delete Bus"
        } else {
            "Delete Track"
        })
        .clicked()
    {
        edit(st, "Delete track", |s| s.delete_track(me));
        ui.close_menu();
    }
    ui.separator();
    add_track_items(ui, st, Place::Track(ti, below));
    ui.separator();
    let buses: Vec<(TrackId, String, bool)> = st
        .session
        .tracks
        .iter()
        .filter(|b| b.kind == TrackKind::Bus && b.id != me)
        .map(|b| (b.id, crate::surround::bus_label(&st.session, b), st.session.can_route(me, b.id)))
        .collect();
    ui.menu_button(tr("Output To"), |ui| {
        if ui.radio(t.output.is_none(), tr("Master")).clicked() {
            edit(st, "Output", |s| {
                s.track_mut(me).map(|t| t.output = None).is_some()
            });
            ui.close_menu();
        }
        for (id, name, ok) in &buses {
            let r = ui.add_enabled(*ok, egui::RadioButton::new(t.output == Some(*id), name));
            if r.clicked() {
                let id = *id;
                edit(st, "Output", |s| {
                    s.track_mut(me).map(|t| t.output = Some(id)).is_some()
                });
                ui.close_menu();
            }
        }
    });
    ui.menu_button(tr("Add Send To"), |ui| {
        if buses.is_empty() {
            ui.label(tr("Add a bus track first."));
        }
        for (id, name, ok) in &buses {
            let has = t.sends.iter().any(|s| s.bus == *id);
            if ui
                .add_enabled(*ok && !has, egui::Button::new(name))
                .clicked()
            {
                let id = *id;
                edit(st, "Add send", |s| {
                    s.track_mut(me)
                        .map(|t| {
                            t.sends.push(Send {
                                bus: id,
                                level_db: 0.0,
                                pre_fader: false,
                                pan: 0.0,
                                enabled: true,
                                ext_id: None,
                            })
                        })
                        .is_some()
                });
                ui.close_menu();
            }
        }
    });
    ui.separator();
    let toggles: [(&str, bool, Flag, &str); 5] = [
        (
            "Pre-render",
            t.prerender,
            |t| &mut t.prerender,
            "Render the track's clips and effects ahead in the background; playback uses the render so its plug-ins rest. Fader, pan, sends and output stay live.",
        ),
        (
            "Fold to Mono after Effects",
            t.mono,
            |t| &mut t.mono,
            "Fold left and right together after the effects (also on the track's Mono button)",
        ),
        (
            "Invert Polarity",
            t.polarity,
            |t| &mut t.polarity,
            "Flip the track's polarity",
        ),
        (
            "Solo Safe",
            t.solo_safe,
            |t| &mut t.solo_safe,
            "Stay heard while other tracks are soloed (a shared reverb bus)",
        ),
        (
            "Gather Routed Tracks",
            t.gather,
            |t| &mut t.gather,
            "Keep the tracks routed into this bus together right under it, in their track order",
        ),
    ];
    for (label, on, field, tip) in toggles {
        if label == "Invert Polarity" && t.kind == TrackKind::Bus {
            continue;
        }
        let tip = if label == "Pre-render" && t.kind == TrackKind::Bus {
            "Render the bus with every track feeding it, ahead in the background; playback uses the render so the bus's and its tracks' plug-ins rest. The bus's fader, pan, sends and output stay live. Plays live while another track is soloed."
        } else {
            tip
        };
        if label == "Gather Routed Tracks" && t.kind != TrackKind::Bus {
            continue;
        }
        // (It is greyed out with the reason above.)
        if label == "Fold to Mono after Effects" && no_mono.is_some() {
            continue;
        }
        if ui
            .add(egui::SelectableLabel::new(on, label))
            .on_hover_text(tip)
            .clicked()
        {
            edit(st, label, |s| {
                s.track_mut(me)
                    .map(|t| {
                        let f = field(t);
                        *f = !*f;
                    })
                    .is_some()
            });
            ui.close_menu();
        }
    }
    // Unfold the track into its layers (when its clips overlap), or fold
    // it back.
    if t.kind == TrackKind::Audio && (st.unfolded(ti) || crate::layers::count(&t.clips) >= 2) {
        let open = st.unfolded(ti);
        if ui
            .add(egui::SelectableLabel::new(open, tr("Unfold Layers")))
            .on_hover_text(tr(
                "Every clip in a band of its own, the top layer at the top. Drag a clip up or down to change which one is heard where they overlap.",
            ))
            .clicked()
        {
            st.toggle_layers(ti);
            ui.close_menu();
        }
    }
    ui.menu_button(tr("Automation"), |ui| {
        for m in af2_core::automation::AutomationMode::ALL {
            if ui.radio(t.automation == m, m.label()).clicked() {
                edit(st, "Automation mode", |s| {
                    s.track_mut(me).map(|t| t.automation = m).is_some()
                });
                ui.close_menu();
            }
        }
        ui.separator();
        if ui
            .add(egui::SelectableLabel::new(t.show_lanes, "Show Lanes"))
            .clicked()
        {
            edit(st, "Show lanes", |s| {
                s.track_mut(me)
                    .map(|t| t.show_lanes = !t.show_lanes)
                    .is_some()
            });
            ui.close_menu();
        }
        ui.menu_button(tr("Add Lane"), |ui| crate::mixing::lanes_menu(ui, st, ti));
        if !t.lanes.is_empty() {
            ui.menu_button(tr("Remove Lane"), |ui| {
                for (k, l) in t.lanes.iter().enumerate() {
                    if ui.button(l.target.label()).clicked() {
                        edit(st, "Remove lane", |s| {
                            s.track_mut(me).map(|t| t.lanes.remove(k)).is_some()
                        });
                        ui.close_menu();
                    }
                }
            });
        }
    });
}

fn empty_items(ui: &mut egui::Ui, st: &mut State, at: MenuAt) {
    let sel = st.session_sel;
    let sel_track = st.selected_track;
    soon(ui, "Paste");
    ui.menu_button(tr("Ripple Delete"), |ui| {
        if ui
            .add_enabled(
                st.selected_clip.is_some(),
                egui::Button::new(tr("Selected Clips")),
            )
            .clicked()
        {
            if let Some(c) = st.selected_clip.take() {
                edit(st, "Ripple delete", |s| {
                    crate::overlap::forget_crossfades(s, &[c]);
                    s.ripple_delete_clips(&[c]);
                    true
                });
            }
            ui.close_menu();
        }
        if ui
            .add_enabled(
                sel.is_some() && sel_track.is_some(),
                egui::Button::new(tr("Time Selection in Selected Track")),
            )
            .clicked()
        {
            if let (Some((a, b)), Some(t)) = (sel, sel_track) {
                edit(st, "Ripple delete", |s| {
                    s.ripple_delete_time(a, b, Some(&[t]));
                    true
                });
                st.session_sel = None;
            }
            ui.close_menu();
        }
        if ui
            .add_enabled(
                sel.is_some(),
                egui::Button::new(tr("Time Selection in All Tracks")),
            )
            .clicked()
        {
            if let Some((a, b)) = sel {
                edit(st, "Ripple delete", |s| {
                    s.ripple_delete_time(a, b, None);
                    true
                });
                st.session_sel = None;
            }
            ui.close_menu();
        }
        let track = at
            .track
            .and_then(|i| st.session.tracks.get(i))
            .map(|t| t.id);
        if ui
            .add_enabled(track.is_some(), egui::Button::new(tr("Gap Between Clips")))
            .clicked()
        {
            if let Some(t) = track {
                edit(st, "Ripple delete gap", |s| s.ripple_delete_gap(t, at.t));
            }
            ui.close_menu();
        }
    });
    ui.menu_button(tr("Select"), |ui| {
        if ui.button(tr("Select All Time")).clicked() {
            let d = st.session.duration();
            if d > 0.0 {
                st.session_sel = Some((0.0, d));
            }
            ui.close_menu();
        }
        if ui.button(tr("Select Current View Time")).clicked() {
            let v = st.session_view;
            st.session_sel = Some((v.start.max(0.0), v.start + v.len));
            ui.close_menu();
        }
        if ui
            .add_enabled(
                st.selected_clip.is_some(),
                egui::Button::new(tr("Select Time Around Selected Clip")),
            )
            .clicked()
        {
            if let Some((ti, ci)) = st.selected_clip.and_then(|c| st.session.find_clip(c)) {
                let c = &st.session.tracks[ti].clips[ci];
                st.session_sel = Some((c.start, c.end()));
            }
            ui.close_menu();
        }
        if ui
            .add_enabled(
                sel_track.is_some(),
                egui::Button::new(tr("Next Clip in Selected Track")),
            )
            .clicked()
        {
            if let Some(t) = sel_track.and_then(|t| st.session.track_index(t)) {
                let cur = st.session_cursor;
                let next = st.session.tracks[t]
                    .clips
                    .iter()
                    .filter(|c| c.start > cur + 1e-6)
                    .min_by(|a, b| a.start.total_cmp(&b.start))
                    .map(|c| (c.id, c.start));
                if let Some((id, start)) = next {
                    st.selected_clip = Some(id);
                    st.set_cursor(start);
                }
            }
            ui.close_menu();
        }
        if ui
            .add_enabled(sel.is_some(), egui::Button::new(tr("Clear Time Selection")))
            .clicked()
        {
            st.session_sel = None;
            ui.close_menu();
        }
    });
    ui.menu_button(tr("Groups"), |ui| {
        soon(ui, "Group Clips");
        soon(ui, "Ungroup Selected Clips");
    });
    ui.menu_button(tr("Track"), |ui| {
        add_track_items(ui, st, at.track.map_or(Place::End, |t| Place::Track(t, at.below)));
        ui.separator();
        if ui.button(tr("Delete Empty Tracks")).clicked() {
            edit(st, "Delete empty tracks", |s| s.delete_empty_tracks() > 0);
            ui.close_menu();
        }
        ui.separator();
        if ui
            .add_enabled(
                sel_track.is_some(),
                egui::Button::new(tr("Delete Selected Track")),
            )
            .clicked()
        {
            if let Some(t) = sel_track {
                edit(st, "Delete track", |s| s.delete_track(t));
                st.selected_track = None;
            }
            ui.close_menu();
        }
        if ui
            .add_enabled(
                sel_track.is_some(),
                egui::Button::new(tr("Duplicate Selected Track")),
            )
            .clicked()
        {
            if let Some(t) = sel_track {
                edit(st, "Duplicate track", |s| s.duplicate_track(t).is_some());
            }
            ui.close_menu();
        }
    });
    ui.menu_button(tr("Insert"), |ui| {
        if ui.button(tr("Files at Playhead...")).clicked() {
            ui.close_menu();
            if let Some(paths) = crate::file_dialog::FileDialog::new()
                .add_filter("Audio", af2_io::EXTENSIONS)
                .pick_files()
            {
                let track = at
                    .track
                    .and_then(|i| st.session.tracks.get(i))
                    .map(|t| t.id)
                    .or(sel_track);
                let cursor = st.session_cursor;
                st.import_paths(
                    paths,
                    crate::sessions::Layout::Drop {
                        track,
                        at: cursor,
                        alt: false,
                    },
                );
            }
        }
        if ui.button(tr("Files as Tracks...")).clicked() {
            ui.close_menu();
            if let Some(paths) = crate::file_dialog::FileDialog::new()
                .add_filter("Audio", af2_io::EXTENSIONS)
                .pick_files()
            {
                st.import_paths(paths, crate::sessions::Layout::AsTracks);
            }
        }
        soon(ui, "Silence...");
    });
    ui.menu_button(tr("Marker"), |ui| {
        if ui.button(tr("Add Cue Marker at Playhead")).clicked() {
            st.add_marker();
            ui.close_menu();
        }
        if ui.button(tr("Add Cue Marker Here")).clicked() {
            st.add_marker_at(at.t);
            ui.close_menu();
        }
    });
    ui.separator();
    ui.menu_button(tr("Mixdown Session to New File"), |ui| mixdown_items(ui, st));
    ui.menu_button(tr("Export Mixdown"), |ui| {
        if ui.button(tr("Entire Session...")).clicked() {
            crate::export::open_mixdown(st);
            ui.close_menu();
        }
    });
    ui.menu_button(tr("Bounce to New Track"), |ui| {
        match sel_track {
            Some(t) => bounce_items(ui, st, t, tr("Selected Track"), true),
            None => bounce_items(ui, st, 0, tr("Selected Track"), false),
        }
    });
    ui.separator();
    if ui.button(tr("Session Properties...")).clicked() {
        st.sessions.props = Some(crate::sessions::PropsDraft {
            name: st.session.name.clone(),
            rate: st.session.rate,
        });
        ui.close_menu();
    }
}

/// What a render in the app gives in this session: in 3D Space the
/// speaker bed in the session's layout or stereo, by a submenu named
/// `label`; else stereo, by a plain item. Calls `go` with whether it is
/// the bed.
fn render_items(
    ui: &mut egui::Ui,
    st: &mut State,
    label: &str,
    enabled: bool,
    why_not: &str,
    go: impl FnOnce(&mut State, bool),
) {
    let Some(layout) = st.session.space else {
        let mut r = ui.add_enabled(enabled, egui::Button::new(label));
        if !why_not.is_empty() {
            r = r.on_disabled_hover_text(why_not);
        }
        if r.clicked() {
            go(st, false);
            ui.close_menu();
        }
        return;
    };
    ui.add_enabled_ui(enabled, |ui| {
        ui.menu_button(label, |ui| {
            let mut pick = None;
            if ui
                .button(layout.label())
                .on_hover_text(tr("A channel for every speaker, as Export Speaker Bed writes it"))
                .clicked()
            {
                pick = Some(true);
            }
            if af2_space::speakers(layout).len() > 2
                && ui
                    .button(tr("Stereo"))
                    .on_hover_text(tr("Every speaker folded to left and right, as Export Mixdown writes it"))
                    .clicked()
            {
                pick = Some(false);
            }
            if let Some(bed) = pick {
                go(st, bed);
                ui.close_menu();
            }
        });
    });
}

/// Mixdown Session to New File: the whole session, the time selection or
/// the selected clip.
pub(crate) fn mixdown_items(ui: &mut egui::Ui, st: &mut State) {
    use crate::export::MixRange;
    let (sel, clip) = (st.session_sel.is_some(), st.selected_clip.is_some());
    for (label, range, on, why) in [
        (tr("Entire Session"), MixRange::Session, true, ""),
        (
            tr("Time Selection"),
            MixRange::Selection,
            sel,
            tr("Drag across the ruler or lanes to select a time range first"),
        ),
        (tr("Selected Clips"), MixRange::SelectedClips, clip, tr("Select a clip first")),
    ] {
        render_items(ui, st, label, on, why, |st, bed| mixdown_new(st, range, bed));
    }
}

fn bounce_items(ui: &mut egui::Ui, st: &mut State, track: TrackId, label: &str, on: bool) {
    let why = tr("Click a track's header to select it first");
    render_items(ui, st, label, on, why, |st, bed| {
        st.selected_track = Some(track);
        crate::export::bounce(st, bed);
    });
}

/// Mixes the session (or a part of it) into a new file in the Waveform
/// editor, which shows it (not whichever file it had open, or none). In
/// 3D Space: the speaker bed (`bed`), or its stereo fold.
pub(crate) fn mixdown_new(st: &mut State, range: crate::export::MixRange, bed: bool) {
    let bed = bed && st.session.space.is_some();
    // The bed is what Export Speaker Bed writes, from the session itself;
    // stereo may use the tracks' pre-renders.
    let (mut s, a, b) = if bed || range == crate::export::MixRange::SelectedClips {
        crate::export::mix_source(st, range)
    } else {
        let (_, a, b) = crate::export::mix_source(st, range);
        (st.heard_session().into_owned(), a, b)
    };
    if b <= a {
        st.toast(tr("Nothing to mix down yet"));
        return;
    }
    if st.export.job.is_some() {
        st.toast(tr("Wait for the export in progress to finish"));
        return;
    }
    // The entire session rings on past its end until effect tails have
    // died away (as Export Mixdown does); a time selection is exact. It
    // renders in the background, with progress and Cancel.
    let tail = crate::export::rings_on(st, range).then_some(af2_engine::Tail::MIXDOWN);
    let rate = st.session.rate;
    let mut mask = None;
    if s.space.is_some() {
        let o = if bed {
            crate::space_export::BedOptions::default()
        } else {
            crate::space_export::BedOptions::STEREO
        };
        (_, mask, _) = o.prepare(&mut s);
    }
    let program = af2_engine::mix_program(&s, &|m| st.heard_media(m), rate);
    let name = match s.space.filter(|_| bed) {
        Some(l) => format!("{} Mixdown {}", st.session.name, l.label()),
        None => format!("{} Mixdown", st.session.name),
    };
    crate::export::spawn_mix_to_new(st, program, rate, a, b, tail, name, bed, mask);
}

/// The menu bar's Multitrack menu, top part, laid out as Audiform 1 and
/// Audition lay it out: Tracks, Insert Files, Mixdown, Bounce, Metronome,
/// Clip Keyframe Editing, Track Visibility. The rest (playback, Spoken
/// Word, export, clip edits) follows it in ui.rs.
pub fn multitrack_menu_top(ui: &mut egui::Ui, st: &mut State) {
    let sel_track = st.selected_track;
    let has_session = !st.no_session() || !st.session.tracks.is_empty();
    ui.menu_button(tr("Tracks"), |ui| {
        add_track_items(ui, st, Place::Here);
        ui.separator();
        if ui
            .add_enabled(
                sel_track.is_some(),
                egui::Button::new(tr("Duplicate Selected Track")),
            )
            .on_disabled_hover_text(tr("Click a track's header to select it first"))
            .clicked()
        {
            if let Some(t) = sel_track {
                edit(st, "Duplicate track", |s| s.duplicate_track(t).is_some());
            }
            ui.close_menu();
        }
        if ui
            .add_enabled(
                sel_track.is_some(),
                egui::Button::new(tr("Delete Selected Track")),
            )
            .on_disabled_hover_text(tr("Click a track's header to select it first"))
            .clicked()
        {
            if let Some(t) = sel_track {
                edit(st, "Delete track", |s| s.delete_track(t));
                st.selected_track = None;
            }
            ui.close_menu();
        }
        if ui.button(tr("Delete Empty Tracks")).clicked() {
            edit(st, "Delete empty tracks", |s| s.delete_empty_tracks() > 0);
            ui.close_menu();
        }
    });
    if ui
        .add_enabled(has_session, egui::Button::new(tr("Insert Files...")))
        .on_hover_text(tr(
            "Files onto the selected track (or the first) at the playhead",
        ))
        .clicked()
    {
        ui.close_menu();
        if let Some(paths) = crate::file_dialog::FileDialog::new()
            .add_filter("Audio", af2_io::EXTENSIONS)
            .pick_files()
        {
            let track = sel_track.or(st.session.tracks.first().map(|t| t.id));
            let cursor = st.session_cursor;
            st.import_paths(
                paths,
                crate::sessions::Layout::Drop {
                    track,
                    at: cursor,
                    alt: false,
                },
            );
        }
    }
    ui.separator();
    ui.menu_button(tr("Mixdown Session to New File"), |ui| mixdown_items(ui, st));
    ui.menu_button(tr("Bounce to New Track"), |ui| {
        match sel_track {
            Some(t) => bounce_items(ui, st, t, tr("Selected Track"), true),
            None => bounce_items(ui, st, 0, tr("Selected Track"), false),
        }
        soon(ui, "Time Selection");
        soon(ui, "Selected Clips Only");
    });
    ui.separator();
    ui.menu_button(tr("Metronome"), |ui| {
        let mut m = st.session.tempo.metronome;
        if ui.checkbox(&mut m, tr("Enable Metronome")).changed() {
            st.session.tempo.metronome = m;
            st.live_metronome();
        }
        if ui.button(tr("Tempo and Time Signature...")).clicked() {
            st.tempo_ui.open = true;
            ui.close_menu();
        }
    });
    ui.separator();
    // Clip keyframes: every audio clip's volume and pan lines, to edit.
    let mut keys = st.prefs.clip_lines;
    if ui
        .checkbox(&mut keys, tr("Enable Clip Keyframe Editing"))
        .on_hover_text(tr(
            "Show every audio clip's volume and pan lines, to drag their keyframes",
        ))
        .changed()
    {
        st.prefs.clip_lines = keys;
        st.prefs.save();
    }
    ui.separator();
    ui.menu_button(tr("Track Visibility"), |ui| {
        soon(ui, "Hide Selected Track");
        soon(ui, "Show All Tracks");
        ui.separator();
        soon(ui, "Show Only Audio Tracks");
        soon(ui, "Show Only Bus Tracks");
        soon(ui, "Show Only Tracks with Clips");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_items_change_only_stereo_clips_source_channels() {
        let mut st = State::new();
        let stereo = st.add_doc(
            "s.wav".into(),
            None,
            af2_core::AudioBuffer::new(48_000, 2, 4_800),
        );
        let mono = st.add_doc(
            "m.wav".into(),
            None,
            af2_core::AudioBuffer::new(48_000, 1, 4_800),
        );
        let (ms, mm) = (
            st.media_for_doc(stereo).unwrap(),
            st.media_for_doc(mono).unwrap(),
        );
        let t = st.session.tracks[0].id;
        let a = st.session.add_clip(t, ms, 0.0).unwrap();
        let b = st.session.add_clip(t, mm, 5.0).unwrap();
        assert_eq!(stereo_clips(&st.session, t), 1);
        let map = |st: &State, id| {
            let (ti, ci) = st.session.find_clip(id).unwrap();
            st.session.tracks[ti].clips[ci].props.channel_map.clone()
        };
        assert!(set_stereo(&mut st.session, t, true));
        let m = map(&st, a).unwrap();
        assert_eq!(
            (m[0].left, m[0].right, m[1].left, m[1].right),
            (0.0, 1.0, 1.0, 0.0)
        );
        assert_eq!(map(&st, b), None);
        assert!(
            !set_stereo(&mut st.session, t, true),
            "the same again changes nothing"
        );
        assert!(set_stereo(&mut st.session, t, false));
        assert!(map(&st, a)
            .unwrap()
            .iter()
            .all(|c| c.left == 0.5 && c.right == 0.5));
    }
}
