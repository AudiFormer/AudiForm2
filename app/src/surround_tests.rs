// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

use super::*;
use crate::export::MixRange;
use crate::state::ToastAction;
use af2_core::AudioBuffer;

const RATE: u32 = 48_000;

/// Each channel a tone of its own (so none can be taken for another).
fn tones(channels: usize, secs: f64) -> AudioBuffer {
    let n = (secs * RATE as f64) as usize;
    let mut b = AudioBuffer::new(RATE, channels, n);
    for (k, ch) in b.channels.iter_mut().enumerate() {
        let w = std::f32::consts::TAU * (60.0 + 110.0 * k as f32) / RATE as f32;
        for (i, x) in ch.iter_mut().enumerate() {
            *x = (i as f32 * w).sin() * 0.1;
        }
    }
    b
}

fn blank(space: Option<SpaceLayout>) -> State {
    crate::fx::register();
    let mut st = State::new();
    st.engine = None;
    st.session = Session::new("s", RATE, 0);
    st.session.space = space;
    st.mode = crate::state::Mode::Multitrack;
    st
}

/// A track holding a file of `channels`.
fn track(st: &mut State, channels: usize, mask: Option<u32>) -> TrackId {
    let d = st.add_doc(format!("{channels}.wav"), None, tones(channels, 1.0));
    st.docs.last_mut().unwrap().channel_mask = mask;
    let t = st.add_track_kind(TrackKind::Audio);
    st.place_doc(d, t, 0.0);
    t
}

fn wait(st: &mut State) {
    let ctx = egui::Context::default();
    for _ in 0..2000 {
        crate::export::poll(st, &ctx);
        if st.export.job.is_none() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("still rendering");
}

fn bed(st: &State, secs: f64) -> AudioBuffer {
    st.render_mix(0.0, secs, true)
}

fn same(a: &AudioBuffer, b: &AudioBuffer, most: f32) {
    assert_eq!(a.num_channels(), b.num_channels());
    for (c, (x, y)) in a.channels.iter().zip(&b.channels).enumerate() {
        for i in 0..x.len().min(y.len()) {
            assert!((x[i] - y[i]).abs() <= most, "channel {c} frame {i}: {} {}", x[i], y[i]);
        }
    }
}

fn undo(st: &mut State) {
    st.undo();
}

#[test]
fn adding_a_5_1_track_or_a_3d_bus_is_one_step_and_turns_3d_on() {
    for kind in [TrackKind::Audio, TrackKind::Bus] {
        let mut st = blank(None);
        assert!(add_track_label(&st).contains("5.1"));
        let id = st.add_track_here(kind);
        set_up(&mut st, id);
        assert_eq!(st.session.space, Some(SpaceLayout::Surround51));
        let t = &st.session.tracks[0];
        let want = if kind == TrackKind::Bus { "3D Bus" } else { "5.1" };
        assert_eq!(badge(&st.session, t).as_deref(), Some(want));
        assert!(st.toasts.iter().any(|t| t.text.contains("5.1")), "it says so");
        undo(&mut st);
        assert!(st.session.space.is_none() && st.session.tracks.is_empty());
    }
    // The session's own layout otherwise, and nothing said.
    let mut st = blank(Some(SpaceLayout::Surround714));
    assert!(add_track_label(&st).contains("7.1.4"));
    let id = st.add_track_here(TrackKind::Audio);
    set_up(&mut st, id);
    assert_eq!(badge(&st.session, &st.session.tracks[0]).as_deref(), Some("7.1.4"));
    assert!(st.toasts.is_empty());
}

#[test]
fn a_track_says_what_it_plays_from() {
    let mut st = blank(Some(SpaceLayout::Surround51));
    let t = track(&mut st, 6, None);
    let s = &st.session;
    assert_eq!(plays(s, &s.tracks[0]), Plays::Speakers);
    assert_eq!(badge(s, &s.tracks[0]).as_deref(), Some("5.1"));
    assert!(!crate::space::is_placed(s, &s.tracks[0]), "no spot to drag");
    assert!(lit(s, &s.tracks[0]).iter().all(|v| (*v - 1.0).abs() < 1e-6));
    assert!(no_mono(s, &s.tracks[0]).is_some());
    // A stereo clip beside it: both.
    let d = st.add_doc("two.wav".into(), None, tones(2, 1.0));
    st.place_doc(d, t, 1.0);
    let s = &st.session;
    assert_eq!(plays(s, &s.tracks[0]), Plays::Both);
    assert!(crate::space::is_placed(s, &s.tracks[0]));
    assert_eq!(badge(s, &s.tracks[0]).as_deref(), Some("5.1"));
    // Folded: an ordinary placed track.
    st.session.tracks[0].clips[0].props.fold_channels = true;
    let s = &st.session;
    assert_eq!(plays(s, &s.tracks[0]), Plays::Spot);
    assert_eq!(badge(s, &s.tracks[0]), None);
}

#[test]
fn a_files_own_layout_goes_with_its_clip() {
    // 5.1.2 has eight channels, as 7.1 has: its mask tells them apart.
    let mut st = blank(Some(SpaceLayout::Surround512));
    let mask = af2_space::pan::channel_mask(SpaceLayout::Surround512);
    track(&mut st, 8, Some(mask));
    track(&mut st, 8, None);
    let s = &st.session;
    assert!(s.tracks[0].clips[0].props.speakers.is_some());
    assert!(s.tracks[1].clips[0].props.speakers.is_none());
    assert_eq!(badge(s, &s.tracks[0]).as_deref(), Some("5.1.2"));
    assert_eq!(badge(s, &s.tracks[1]).as_deref(), Some("7.1"));
}

#[test]
fn three_d_is_offered_once_for_a_session() {
    let offers = |st: &State| st.toasts.iter().filter(|t| t.action == Some(ToastAction::TurnOn3d)).count();
    let mut st = blank(None);
    track(&mut st, 2, None);
    assert_eq!(offers(&st), 0);
    track(&mut st, 6, None);
    assert_eq!(offers(&st), 1);
    track(&mut st, 6, None);
    assert_eq!(offers(&st), 1);
    // Not again once the clips were taken out either.
    st.session.tracks.clear();
    track(&mut st, 6, None);
    assert_eq!(offers(&st), 1);
    turn_on(&mut st);
    assert_eq!(st.session.space, Some(SpaceLayout::Surround51));
    undo(&mut st);
    assert!(st.session.space.is_none());
    // In 3D already: nothing to offer.
    let mut st = blank(Some(SpaceLayout::Surround51));
    track(&mut st, 6, None);
    assert_eq!(offers(&st), 0);
}

/// A session with a 5.1 track, a placed stereo track and a 3D Bus with an
/// effect that rings on.
fn mixed(layout: SpaceLayout) -> State {
    let mut st = blank(Some(layout));
    let a = track(&mut st, 6, None);
    let b = track(&mut st, 2, None);
    let bus = st.add_track_kind(TrackKind::Bus);
    let t = st.session.track_mut(bus).unwrap();
    t.spatial.room = true;
    t.chain.push(crate::rack::new_slot("limiter"));
    st.session.track_mut(a).unwrap().output = Some(bus);
    let t = st.session.track_mut(b).unwrap();
    t.pos.x = -0.6;
    t.pos.y = -0.3;
    t.pos.lfe = 0.5;
    st.session.master_chain.push(crate::rack::new_slot("amplify"));
    st
}

#[test]
fn a_mixdown_to_a_new_file_is_the_exported_bed_and_plays_back_as_it() {
    for layout in [SpaceLayout::Surround51, SpaceLayout::Surround714, SpaceLayout::Surround512] {
        let mut st = mixed(layout);
        // What Export Speaker Bed writes.
        let dir = std::env::temp_dir().join(format!("af2-bed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bed.wav");
        crate::export::bed_to(&mut st, path.clone());
        wait(&mut st);
        let file = af2_io::open_file(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        st.current = None;

        crate::lane_menu::mixdown_new(&mut st, MixRange::Session, true);
        wait(&mut st);
        let d = st.doc().expect("it opens");
        let n = af2_space::speakers(layout).len();
        assert_eq!(d.buf.num_channels(), n);
        assert_eq!(d.speaker_mask(), Some(af2_space::pan::channel_mask(layout)));
        assert!(d.dirty && d.path.is_none(), "not saved yet");
        assert_eq!(d.buf.frames(), file.buf.frames());
        same(&d.buf, &file.buf, 0.0);

        // Back on a track of an empty session: the same bed again.
        let (id, mixed) = (d.id, d.buf.clone());
        st.session.tracks.clear();
        st.session.master_chain.clear();
        let t = st.add_track_kind(TrackKind::Audio);
        st.place_doc(id, t, 0.0);
        assert_eq!(badge(&st.session, &st.session.tracks[0]).as_deref(), Some(layout.label()));
        same(&bed(&st, 1.0), &mixed, 1e-7);
    }
}

#[test]
fn a_stereo_mixdown_in_3d_is_the_fold_whatever_is_listened_to() {
    let mut st = mixed(SpaceLayout::Surround51);
    st.session.monitor = af2_core::space::Monitor::Binaural;
    crate::lane_menu::mixdown_new(&mut st, MixRange::Session, false);
    wait(&mut st);
    let d = st.doc().unwrap();
    assert_eq!((d.buf.num_channels(), d.speaker_mask()), (2, None));
    let got = d.buf.clone();
    st.session.monitor = af2_core::space::Monitor::StereoFold;
    same(&st.render_mix(0.0, 1.0, false), &got, 0.0);
}

#[test]
fn bouncing_keeps_the_speakers_of_a_5_1_track_and_a_3d_bus() {
    for bus in [false, true] {
        let mut st = mixed(SpaceLayout::Surround51);
        st.session.master_chain.clear();
        // Another sender into the bus, heard elsewhere too.
        let c = track(&mut st, 1, None);
        let b = st.session.tracks[2].id;
        st.session.track_mut(c).unwrap().sends.push(af2_core::Send {
            bus: b,
            level_db: 0.0,
            pre_fader: false,
            pan: 0.0,
            enabled: true,
            ext_id: None,
        });
        st.selected_track = Some(st.session.tracks[if bus { 2 } else { 0 }].id);
        crate::export::bounce(&mut st, true);
        wait(&mut st);
        let t = st.session.tracks.last().unwrap();
        assert_eq!(t.clips.len(), 1, "bus {bus}");
        assert_eq!(badge(&st.session, t).as_deref(), Some("5.1"));
        let new = t.id;
        // The bounce alone is what the source gave alone.
        let only = |st: &State, keep: &dyn Fn(TrackId) -> bool| {
            let mut s = st.session.clone();
            for t in &mut s.tracks {
                t.mute = t.kind != TrackKind::Bus && !keep(t.id);
            }
            let p = af2_engine::mix_program(&s, &|m| st.media_buffer(m), RATE);
            af2_engine::render_bed(p, RATE, 0.0, 1.0)
        };
        let back = only(&st, &|t| t == new);
        let was = if bus {
            // The 5.1 track, and the sender's send without its own output.
            let mut s = st.session.clone();
            s.tracks.retain(|t| t.id != new && t.id != st.session.tracks[1].id);
            let p = af2_engine::mix_program(&s, &|m| st.media_buffer(m), RATE);
            let all = af2_engine::render_bed(p, RATE, 0.0, 1.0);
            s.track_mut(c).unwrap().sends.clear();
            s.tracks[0].mute = true;
            let p = af2_engine::mix_program(&s, &|m| st.media_buffer(m), RATE);
            let dry = af2_engine::render_bed(p, RATE, 0.0, 1.0);
            let mut out = all.clone();
            for (o, d) in out.channels.iter_mut().zip(&dry.channels) {
                for (o, d) in o.iter_mut().zip(d.iter()) {
                    *o -= d;
                }
            }
            out
        } else {
            let first = st.session.tracks[0].id;
            only(&st, &|t| t == first)
        };
        same(&back, &was, 1e-4);
    }
}

#[test]
fn a_pre_rendered_5_1_track_sounds_as_it_does_live() {
    let mut st = mixed(SpaceLayout::Surround51);
    let id = st.session.tracks[0].id;
    st.session.track_mut(id).unwrap().chain.push(crate::rack::new_slot("amplify"));
    st.session.track_mut(id).unwrap().volume_db = -3.0;
    // (A level of its own each run: no earlier run's render is found.)
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    st.session.tracks[0].clips[0].gain_db = -(nanos as f32 * 1e-9);
    let live = bed(&st, 1.0);
    st.session.track_mut(id).unwrap().prerender = true;
    st.session_version += 1;
    for _ in 0..1000 {
        st.prerender_poll();
        if st.prerender_status(id) == Some(crate::prerender::Status::Ready) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let h = st.heard_session();
    let t = h.tracks.iter().find(|t| t.id == id).unwrap();
    assert!(t.chain.is_empty() && from_speakers(&h, &t.clips[0]));
    drop(h);
    // (Streamed from disk, as playback hears it.)
    same(&bed(&st, 1.0), &live, 1e-6);
    // With a stereo clip on it too it plays live: one file can't hold both.
    let d = st.add_doc("two.wav".into(), None, tones(2, 1.0));
    st.place_doc(d, id, 2.0);
    st.prerender_poll();
    assert_ne!(st.prerender_status(id), Some(crate::prerender::Status::Ready));
}

#[test]
fn stems_and_the_mixdown_export_can_be_multichannel() {
    use crate::space_export::{BedOptions, BedTarget};
    let mut st = mixed(SpaceLayout::Surround51);
    let dir = std::env::temp_dir().join(format!("af2-mix51-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mix.wav");
    for (mix, channels) in [
        (None, 2),
        (Some(BedOptions { target: BedTarget::Session, film_order: false }), 6),
    ] {
        st.export.mix = mix;
        crate::export::mixdown_to(&mut st, path.clone());
        wait(&mut st);
        assert_eq!(af2_io::decode_file(&path).unwrap().num_channels(), channels);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
