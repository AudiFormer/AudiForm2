// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Multichannel tracks and 3D Buses.
//!
//! A 5.1 track is an ordinary audio track: what makes it one is a clip of
//! a multichannel file, which in 3D Space plays each channel from its own
//! speaker (unless it is set to fold to stereo). "Add 5.1 Track" adds an
//! audio track marked to show as one before it has clips, turning 3D Space
//! on when it is off; a stereo clip on it is placed in the room as on any
//! track. This module answers what a track plays from, puts a file's own
//! speaker layout on its clips, and holds the controls for both.

use egui::{vec2, RichText};

use crate::i18n::{mark, tr};
use crate::state::State;
use crate::theme::{c, Theme};
use af2_core::session::SpeakerSend;
use af2_core::space::SpaceLayout;
use af2_core::{Clip, ClipId, Session, Track, TrackId, TrackKind};
use af2_space::channels;

/// How many channels the file of `clip` has (0 when it is gone).
pub fn width(s: &Session, clip: &Clip) -> usize {
    s.media(clip.media).map_or(0, |m| m.channels as usize)
}

/// Whether `clip` plays each channel from its own speaker.
pub fn from_speakers(s: &Session, clip: &Clip) -> bool {
    s.space.is_some() && width(s, clip) > 2 && !clip.props.fold_channels
}

/// What a track's clips play from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plays {
    /// All placed by the track's spot (or nothing plays).
    Spot,
    /// All from their speakers.
    Speakers,
    /// Some of each.
    Both,
}

pub fn plays(s: &Session, t: &Track) -> Plays {
    let wide = t.clips.iter().filter(|c| from_speakers(s, c)).count();
    if wide == 0 {
        Plays::Spot
    } else if wide == t.clips.len() && t.midi.is_empty() {
        Plays::Speakers
    } else {
        Plays::Both
    }
}

pub fn is_3d_bus(s: &Session, t: &Track) -> bool {
    s.space.is_some() && t.kind == TrackKind::Bus && t.spatial.room
}

/// A layout's short name from its speakers' ("5.1", "7.1.4").
fn layout_name(names: &[String]) -> String {
    let lfe = names.iter().filter(|n| *n == "LFE").count();
    let high = names
        .iter()
        .filter(|n| ["Lt", "Rt", "T"].iter().any(|p| n.starts_with(p)))
        .count();
    let ear = names.len() - lfe - high;
    if high > 0 {
        format!("{ear}.{lfe}.{high}")
    } else {
        format!("{ear}.{lfe}")
    }
}

/// What a file's channels are named as, and so called ("5.1").
pub fn clip_layout(s: &Session, clip: &Clip) -> String {
    let n = width(s, clip);
    let own = clip.props.speakers.as_deref().map(|v| {
        v.iter()
            .map(|x| x.to.clone())
            .collect::<std::collections::HashSet<_>>()
            .len()
            == v.len()
            && v.iter().all(|x| !x.to.is_empty())
    });
    let names: Vec<String> = if own == Some(true) {
        let r = channels::routed(n, clip.props.speakers.as_deref());
        r.into_iter().map(|x| x.to).collect()
    } else {
        channels::names(n, None)
    };
    layout_name(&names)
}

/// The short text a track's header and strip carry in 3D Space: "5.1" when
/// its clips play from their speakers (or it was added to hold such),
/// "3D Bus" on one; None on any other track.
pub fn badge(s: &Session, t: &Track) -> Option<String> {
    let layout = s.space?;
    if t.kind == TrackKind::Bus {
        return t.spatial.room.then(|| tr("3D Bus").to_string());
    }
    let widest = t
        .clips
        .iter()
        .filter(|c| from_speakers(s, c))
        .max_by_key(|c| width(s, c));
    match widest {
        Some(c) => Some(clip_layout(s, c)),
        None => (t.spatial.surround && t.clips.is_empty())
            .then(|| track_layout(Some(layout)).label().to_string()),
    }
}

pub fn badge_tip(t: &Track) -> &'static str {
    if t.kind == TrackKind::Bus {
        tr("A 3D Bus: its inputs keep their places and speakers, and its effects run on every speaker")
    } else {
        tr("Multichannel clips play each channel from its own speaker; stereo and mono clips are placed in the room")
    }
}

/// Why folding the track to mono would do nothing (its sound has speakers,
/// not a left and right), or None when it works.
pub fn no_mono(s: &Session, t: &Track) -> Option<&'static str> {
    (is_3d_bus(s, t) || plays(s, t) == Plays::Speakers)
        .then(|| tr("Not for a track that plays from the speakers"))
}

/// Why pan does nothing in 3D Space.
pub fn pan_tip() -> &'static str {
    tr("3D Space places tracks in the room instead of panning them. The pan is kept for the stereo mix.")
}

/// A bus's name in a routing menu, 3D ones told from stereo ones.
pub fn bus_label(s: &Session, b: &Track) -> String {
    if is_3d_bus(s, b) {
        format!("{} ({})", b.name, tr("3D Bus"))
    } else {
        b.name.clone()
    }
}

/// The layout a new surround track is for: the session's, or 5.1.
fn track_layout(space: Option<SpaceLayout>) -> SpaceLayout {
    space
        .filter(|l| af2_space::speakers(*l).len() > 2)
        .unwrap_or(SpaceLayout::Surround51)
}

/// "Add 5.1 Track", by the session's layout.
pub fn add_track_label(st: &State) -> String {
    tr!("Add {0} Track", track_layout(st.session.space).label())
}

/// Makes the track just added (its undo step is open: the snapshot is
/// from before the add) a surround track or a 3D Bus, turning 3D Space on
/// if it is off.
pub fn set_up(st: &mut State, id: TrackId) {
    let off = st.session.space.is_none();
    let layout = track_layout(st.session.space);
    if off {
        st.session.space = Some(layout);
    }
    if let Some(t) = st.session.track_mut(id) {
        if t.kind == TrackKind::Bus {
            t.spatial.room = true;
        } else {
            t.spatial.surround = true;
        }
    }
    st.session_version += 1;
    if off {
        st.toast(tr!("3D Space is on ({0})", layout.label()));
    }
}

/// Settings of a clip whose file is a bed in `layout`: every channel from
/// its speaker, as it is.
pub fn bed_props(layout: SpaceLayout) -> af2_core::session::ClipProps {
    let n = af2_space::speakers(layout).len();
    af2_core::session::ClipProps {
        speakers: own_speakers(n, Some(af2_space::pan::channel_mask(layout))),
        lfe_direct: true,
        ..Default::default()
    }
}

/// The speakers a file's mask names, when they are not what its channel
/// count says anyway.
fn own_speakers(n: usize, mask: Option<u32>) -> Option<Vec<SpeakerSend>> {
    let names = channels::names(n, mask);
    (n > 2 && names != channels::names(n, None)).then(|| {
        names
            .into_iter()
            .map(|to| SpeakerSend { to, level: 1.0 })
            .collect()
    })
}

/// The layout the file of `clip` says it has, if it says.
pub fn file_layout(st: &State, clip: &Clip) -> Option<Vec<String>> {
    let d = st.doc_by_id(*st.media_docs.get(&clip.media)?)?;
    let mask = d.speaker_mask()?;
    Some(channels::names(d.buf.num_channels(), Some(mask)))
}

/// Clips just put on tracks (before their undo step is made): their files'
/// own speaker layouts.
pub fn settle(st: &mut State, clips: &[ClipId]) {
    for &id in clips {
        let Some((ti, ci)) = st.session.find_clip(id) else {
            continue;
        };
        let clip = &st.session.tracks[ti].clips[ci];
        let Some(d) = st
            .media_docs
            .get(&clip.media)
            .and_then(|d| st.doc_by_id(*d))
        else {
            continue;
        };
        let own = own_speakers(d.buf.num_channels(), d.speaker_mask());
        if own.is_some() {
            st.session.tracks[ti].clips[ci].props.speakers = own;
        }
    }
}

/// Offers 3D Space when the first multichannel clips go into a session
/// with it off: a message with a button, once for a session.
pub fn offer(st: &mut State, clips: &[ClipId]) {
    if st.session.space.is_some() {
        return;
    }
    let s = &st.session;
    let (mut new, mut old) = (None, false);
    for c in s.tracks.iter().flat_map(|t| &t.clips) {
        if width(s, c) > 2 {
            if clips.contains(&c.id) {
                new.get_or_insert_with(|| clip_layout(s, c));
            } else {
                old = true;
            }
        }
    }
    let Some(name) = new.filter(|_| !old) else {
        return;
    };
    if st.sessions.offered_3d.insert(st.sessions.key) {
        let text = tr!("This {0} clip is folded to stereo.", name);
        st.toast_action(text, crate::state::ToastAction::TurnOn3d);
    }
}

/// Turns 3D Space on in the widest layout the session's clips ask for.
pub fn turn_on(st: &mut State) {
    if st.session.space.is_some() {
        return;
    }
    let before = st.session.clone();
    let layout = wanted_layout(&st.session);
    st.session.space = Some(layout);
    st.commit_session("3D Space", before);
    st.toast(tr!("3D Space is on ({0})", layout.label()));
}

fn wanted_layout(s: &Session) -> SpaceLayout {
    let name = s
        .tracks
        .iter()
        .flat_map(|t| &t.clips)
        .filter(|c| width(s, c) > 2)
        .max_by_key(|c| width(s, c))
        .map(|c| clip_layout(s, c));
    SpaceLayout::ALL
        .into_iter()
        .find(|l| Some(l.label()) == name.as_deref())
        .unwrap_or(SpaceLayout::Surround51)
}

/// How many clips of multichannel files the session has.
pub fn wide_clips(s: &Session) -> usize {
    s.tracks
        .iter()
        .flat_map(|t| &t.clips)
        .filter(|c| width(s, c) > 2)
        .count()
}

/// How much each speaker of the layout gets from the track's clips (0 to
/// 1 or so), in the layout's order.
pub fn lit(s: &Session, t: &Track) -> Vec<f32> {
    let Some(layout) = s.space else {
        return Vec::new();
    };
    let mut out = vec![0.0f32; af2_space::speakers(layout).len()];
    for clip in t.clips.iter().filter(|c| from_speakers(s, c)) {
        let chans = channels::routed(width(s, clip), clip.props.speakers.as_deref());
        let names: Vec<String> = chans.iter().map(|c| c.to.clone()).collect();
        for (to, c) in channels::targets(layout, &names).iter().zip(&chans) {
            for (o, g) in out.iter_mut().zip(to.gains()) {
                *o = o.max((g * c.level).abs());
            }
        }
    }
    out
}

/// The layout a track or bus keeps when it is rendered to a file of its
/// own: the session's, when it plays from speakers (all of it, or with
/// `mixed` some of it). None: it renders as stereo.
pub fn bed_layout(s: &Session, id: TrackId, mixed: bool) -> Option<SpaceLayout> {
    let layout = s.space.filter(|l| af2_space::speakers(*l).len() > 2)?;
    let t = s.tracks.iter().find(|t| t.id == id)?;
    if t.kind == TrackKind::Bus {
        return t.spatial.room.then_some(layout);
    }
    match plays(s, t) {
        Plays::Speakers => Some(layout),
        // Its placed clips go with it, unless they aren't placed (into a
        // stereo bus).
        Plays::Both if mixed => {
            let stereo_bus = t
                .output
                .and_then(|o| s.tracks.iter().find(|b| b.id == o))
                .is_some_and(|b| !is_3d_bus(s, b));
            (!stereo_bus).then_some(layout)
        }
        _ => None,
    }
}

// --------------------------------------------------------------- controls

/// From its speakers, or folded to stereo: the choice for one clip. True
/// when changed.
pub fn play_choice(ui: &mut egui::Ui, fold: &mut bool) -> bool {
    let mut ch = ui
        .radio_value(fold, false, tr("From its speakers"))
        .on_hover_text(tr("Each channel of the file plays from its own speaker"))
        .changed();
    ch |= ui
        .radio_value(fold, true, tr("Folded to stereo"))
        .on_hover_text(tr(
            "The file is mixed down to left and right, and placed in the room as a stereo clip",
        ))
        .changed();
    ch
}

/// Which order the file's channels are in: a preset puts every channel on
/// the speaker that order says. True when changed.
pub fn order_choice(
    ui: &mut egui::Ui,
    props: &mut af2_core::session::ClipProps,
    n: usize,
    file: Option<&[String]>,
) -> bool {
    let now: Vec<String> = channels::routed(n, props.speakers.as_deref())
        .into_iter()
        .map(|c| c.to)
        .collect();
    let mut list: Vec<(&str, Vec<String>)> = channels::orders(n)
        .into_iter()
        .map(|(l, v)| (tr(l), v))
        .collect();
    // (Names from `channels::orders`, for the translations.)
    const _: [&str; 2] = [mark("Film"), mark("Sides before rears")];
    if let Some(f) = file.filter(|f| f.len() == n && !list.iter().any(|(_, v)| v == f)) {
        list.insert(0, (tr("From the file"), f.to_vec()));
    }
    let shown = list
        .iter()
        .find(|(_, v)| *v == now)
        .map_or(tr("Custom"), |(l, _)| l);
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(tr("Channel order"));
        egui::ComboBox::from_id_salt("clip-channel-order")
            .selected_text(shown)
            .show_ui(ui, |ui| {
                for (label, names) in &list {
                    let r = ui
                        .selectable_label(*names == now, *label)
                        .on_hover_text(names.join(" "));
                    if r.clicked() && *names != now {
                        set_speakers(props, n, |k, s| s.to.clone_from(&names[k]));
                        changed = true;
                    }
                }
            })
            .response
            .on_hover_text(tr("The order the file's channels are in"));
    });
    changed
}

/// Edits the clip's speakers; back at what the channel count says and full
/// level, it has none of its own.
fn set_speakers(
    props: &mut af2_core::session::ClipProps,
    n: usize,
    mut f: impl FnMut(usize, &mut SpeakerSend),
) {
    let mut v = channels::routed(n, props.speakers.as_deref());
    for (k, s) in v.iter_mut().enumerate() {
        f(k, s);
    }
    props.speakers = (v != channels::routed(n, None)).then_some(v);
}

/// A row per channel of the file: its speaker, level and polarity. Sets
/// `live_drag` while a level is dragged and `done` at the end of an edit,
/// as the clip properties do.
pub fn speaker_rows(
    ui: &mut egui::Ui,
    th: &Theme,
    props: &mut af2_core::session::ClipProps,
    n: usize,
    layout: SpaceLayout,
    live_drag: &mut bool,
    done: &mut bool,
) {
    let speakers = af2_space::pan::layout_info(layout).names;
    let rows = channels::routed(n, props.speakers.as_deref());
    egui::Grid::new("clip-speakers")
        .num_columns(4)
        .spacing(vec2(10.0, 4.0))
        .show(ui, |ui| {
            for h in [tr("Channel"), tr("Speaker"), tr("Level"), tr("Polarity")] {
                ui.label(RichText::new(h).size(10.5).color(c(th.text_dim)));
            }
            ui.end_row();
            for (k, row) in rows.iter().enumerate() {
                ui.label(format!("{}", k + 1));
                let text = |s: &str| {
                    if s.is_empty() {
                        tr("Off").to_string()
                    } else {
                        s.to_string()
                    }
                };
                egui::ComboBox::from_id_salt(("clip-speaker", k))
                    .selected_text(text(&row.to))
                    .width(64.0)
                    .show_ui(ui, |ui| {
                        let mut list: Vec<&str> = speakers.to_vec();
                        // A speaker of the file's this layout has not got:
                        // it plays from the nearest ones.
                        if !row.to.is_empty() && !list.contains(&row.to.as_str()) {
                            list.push(&row.to);
                        }
                        list.push("");
                        for s in list {
                            if ui.selectable_label(row.to == s, text(s)).clicked() && row.to != s {
                                set_speakers(props, n, |i, x| {
                                    if i == k {
                                        x.to = s.to_string();
                                    }
                                });
                                *done = true;
                            }
                        }
                    });
                let mut pct = row.level * 100.0;
                let r = ui.add_enabled(
                    !row.to.is_empty(),
                    egui::DragValue::new(&mut pct)
                        .range(-100.0..=100.0)
                        .speed(0.5)
                        .suffix(" %"),
                );
                if r.changed() {
                    set_speakers(props, n, |i, x| {
                        if i == k {
                            x.level = (pct / 100.0).clamp(-1.0, 1.0);
                        }
                    });
                }
                *live_drag |= r.dragged();
                *done |= r.drag_stopped() || (r.changed() && !r.dragged());
                let mut flip = row.level < 0.0;
                if ui
                    .add_enabled(!row.to.is_empty(), egui::Checkbox::new(&mut flip, "Ø"))
                    .on_hover_text(tr("Flip this channel's polarity"))
                    .changed()
                {
                    set_speakers(props, n, |i, x| {
                        if i == k {
                            x.level = -x.level;
                        }
                    });
                    *done = true;
                }
                ui.end_row();
            }
        });
    if rows.iter().any(|r| r.to == "LFE") {
        let mut filter = !props.lfe_direct;
        if ui
            .checkbox(&mut filter, tr("Filter the LFE channel"))
            .on_hover_text(tr("Off: the file's LFE channel plays as it is. On: only 20 to 120 Hz of it, as with the LFE sends"))
            .changed()
        {
            props.lfe_direct = !filter;
            *done = true;
        }
    }
}

/// The multichannel part of Source Channel Routing, for a file of `n`
/// channels. True when the left and right grid is to follow (the clip
/// folds to stereo).
#[allow(clippy::too_many_arguments)]
pub fn clip_controls(
    ui: &mut egui::Ui,
    th: &Theme,
    props: &mut af2_core::session::ClipProps,
    n: usize,
    space: Option<SpaceLayout>,
    file: Option<&[String]>,
    live_drag: &mut bool,
    done: &mut bool,
) -> bool {
    let Some(layout) = space else {
        // A map of its own says all there is to the fold.
        if props.channel_map.is_none() {
            *done |= order_choice(ui, props, n, file);
        }
        return true;
    };
    *done |= play_choice(ui, &mut props.fold_channels);
    if props.fold_channels {
        if props.channel_map.is_none() {
            *done |= order_choice(ui, props, n, file);
        }
        return true;
    }
    *done |= order_choice(ui, props, n, file);
    speaker_rows(ui, th, props, n, layout, live_drag, done);
    false
}

/// The multichannel clips of a track, in the 3D Space panel and the
/// inspector: how they play, and the way to their channels.
pub fn track_controls(ui: &mut egui::Ui, st: &mut State, ti: usize) {
    let s = &st.session;
    let t = &s.tracks[ti];
    let wide: Vec<ClipId> = t
        .clips
        .iter()
        .filter(|c| width(s, c) > 2)
        .map(|c| c.id)
        .collect();
    if wide.is_empty() {
        if t.spatial.surround && t.clips.is_empty() {
            ui.label(
                RichText::new(tr(
                    "A multichannel file put here plays each channel from its own speaker.",
                ))
                .size(10.0),
            );
        }
        return;
    }
    let pick = st
        .selected_clip
        .filter(|c| wide.contains(c))
        .unwrap_or(wide[0]);
    let first = t.clips.iter().find(|c| c.id == pick).expect("listed");
    ui.label(RichText::new(tr!("{0} clips", clip_layout(s, first))).strong());
    let folds: Vec<bool> = t
        .clips
        .iter()
        .filter(|c| wide.contains(&c.id))
        .map(|c| c.props.fold_channels)
        .collect();
    let (any, all) = (folds.iter().any(|f| *f), folds.iter().all(|f| *f));
    let mut set = None;
    if ui
        .radio(!any, tr("From its speakers"))
        .on_hover_text(tr("Each channel of the file plays from its own speaker"))
        .clicked()
    {
        set = Some(false);
    }
    if ui
        .radio(all, tr("Folded to stereo"))
        .on_hover_text(tr(
            "The file is mixed down to left and right, and placed in the room as a stereo clip",
        ))
        .clicked()
    {
        set = Some(true);
    }
    if ui
        .button(tr("Channel Routing..."))
        .on_hover_text(tr(
            "Which speaker each channel of the clip's file plays from (Clip Properties)",
        ))
        .clicked()
    {
        st.selected_clip = Some(pick);
        st.want_properties = true;
    }
    if let Some(fold) = set {
        crate::lane_menu::edit(st, "Clip properties", |s| {
            let mut changed = false;
            for c in &mut s.tracks[ti].clips {
                if wide.contains(&c.id) && c.props.fold_channels != fold {
                    c.props.fold_channels = fold;
                    changed = true;
                }
            }
            changed
        });
    }
}

#[cfg(test)]
#[path = "surround_tests.rs"]
mod tests;
