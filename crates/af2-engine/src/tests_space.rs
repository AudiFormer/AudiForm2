// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Tests for 3D Space in the mix: placing on the bed, gliding moves, the
//! LFE send and band, 3D Buses, multichannel clips, spot automation.

use std::collections::HashMap;
use std::sync::Arc;

use af2_core::session::{Clip, MediaItem};
use af2_core::space::{LaneCurve, LanePoint, SpaceLane, SpaceLayout, SpaceParam, SpacePos};
use af2_core::{AudioBuffer, EffectSlot, MediaId, Session, TrackId, TrackKind};

use crate::{mix_program, render, render_bed, Program};

const RATE: u32 = 8000;

struct Fixture {
    s: Session,
    bufs: HashMap<MediaId, Arc<AudioBuffer>>,
}

impl Fixture {
    fn new(layout: Option<SpaceLayout>) -> Fixture {
        let mut s = Session::new("space", RATE, 0);
        s.space = layout;
        Fixture {
            s,
            bufs: HashMap::new(),
        }
    }

    /// A track playing `chans` (one Vec per channel) from 0.
    fn track(&mut self, chans: Vec<Vec<f32>>) -> TrackId {
        let id = self.s.add_track();
        let m = self.s.alloc_id();
        let frames = chans[0].len();
        let len = frames as f64 / RATE as f64;
        self.s.media.push(MediaItem {
            id: m,
            name: "m".into(),
            path: None,
            duration: len,
            rate: RATE,
            channels: chans.len() as u16,
            ext_id: None,
        });
        self.bufs.insert(
            m,
            Arc::new(AudioBuffer {
                rate: RATE,
                channels: af2_core::chans(chans),
            }),
        );
        let cid = self.s.alloc_id();
        self.s.track_mut(id).unwrap().clips.push(Clip {
            props: Default::default(),
            id: cid,
            media: m,
            name: "c".into(),
            start: 0.0,
            offset: 0.0,
            length: len,
            gain_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            muted: false,
            ext_id: None,
        });
        id
    }

    fn dc(&mut self, secs: f64) -> TrackId {
        self.track(vec![vec![1.0; (secs * RATE as f64) as usize]])
    }

    fn t(&mut self, id: TrackId) -> &mut af2_core::Track {
        self.s.track_mut(id).unwrap()
    }

    fn program(&self) -> Program {
        let bufs = self.bufs.clone();
        mix_program(&self.s, &move |m| bufs.get(&m).cloned(), RATE)
    }

    fn bed(&self, secs: f64) -> AudioBuffer {
        render_bed(self.program(), RATE, 0.0, secs)
    }
}

fn tone(hz: f64, secs: f64) -> Vec<f32> {
    (0..(secs * RATE as f64) as usize)
        .map(|i| (2.0 * std::f64::consts::PI * hz * i as f64 / RATE as f64).sin() as f32)
        .collect()
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |a, v| a.max(v.abs()))
}

#[test]
fn a_mono_click_at_front_left_lands_only_on_left() {
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    let mut click = vec![0.0f32; 800];
    click[100] = 1.0;
    let id = f.track(vec![click]);
    f.t(id).pos = SpacePos {
        x: -1.0,
        y: 1.0,
        ..SpacePos::default()
    };
    let bed = f.bed(0.1);
    assert!((bed.channels[0][100] - 1.0).abs() < 1e-5);
    for c in 1..6 {
        assert!(peak(&bed.channels[c]) < 1e-6, "speaker {c}");
    }
}

#[test]
fn a_moving_source_glides_with_no_jump() {
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    let id = f.dc(1.0);
    f.t(id).pos.x = -1.0;
    let Program::Mix(mut m) = f.program() else {
        unreachable!()
    };
    let n = crate::BLOCK;
    let dt = 1.0 / RATE as f64;
    let mut out = vec![0.0f32; n * 6];
    m.render(0.0, dt, n, &mut out, true);
    let before = out[(n - 1) * 6];
    assert!((before - 1.0).abs() < 1e-5);
    // Jump the spot to the centre between blocks.
    m.set_space(
        0,
        SpacePos {
            x: 0.0,
            ..SpacePos::default()
        },
    );
    m.render(n as f64 * dt, dt, n, &mut out, true);
    let mut last = before;
    for i in 0..n {
        let v = out[i * 6];
        assert!((v - last).abs() <= 1.0 / n as f32 + 1e-5, "step at {i}");
        last = v;
    }
    assert!(last.abs() < 1e-5 && (out[(n - 1) * 6 + 2] - 1.0).abs() < 1e-5);
}

#[test]
fn an_automated_sweep_keeps_its_power() {
    let mut f = Fixture::new(Some(SpaceLayout::Surround71));
    let id = f.dc(2.0);
    let lane = |param, a, b| SpaceLane {
        param,
        points: vec![
            LanePoint {
                t: 0.0,
                v: a,
                curve: LaneCurve::Linear,
            },
            LanePoint {
                t: 2.0,
                v: b,
                curve: LaneCurve::Linear,
            },
        ],
        enabled: true,
    };
    f.t(id).spatial.lanes = vec![
        lane(SpaceParam::X, -1.0, 1.0),
        lane(SpaceParam::Y, 1.0, -1.0),
    ];
    let bed = f.bed(2.0);
    let frames = bed.frames();
    for i in (0..frames).step_by(37) {
        let p: f32 = bed.channels.iter().map(|c| c[i] * c[i]).sum();
        assert!(p > 0.7 && p < 1.05, "frame {i}: power {p}");
    }
    // It went from front left to back right.
    assert!(bed.channels[0][10] > 0.9);
    assert!(bed.channels[5][frames - 10] > 0.9, "rear right");
}

#[test]
fn a_hold_point_holds_the_spot() {
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    let id = f.dc(1.0);
    f.t(id).spatial.lanes = vec![SpaceLane {
        param: SpaceParam::X,
        points: vec![
            LanePoint {
                t: 0.0,
                v: -1.0,
                curve: LaneCurve::Hold,
            },
            LanePoint {
                t: 0.9,
                v: 1.0,
                curve: LaneCurve::Linear,
            },
        ],
        enabled: true,
    }];
    let bed = f.bed(1.0);
    assert!((bed.channels[0][RATE as usize / 2] - 1.0).abs() < 1e-5);
}

#[test]
fn the_lfe_send_keeps_only_the_sub_band() {
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    let lo = f.track(vec![tone(50.0, 2.0)]);
    f.t(lo).pos.lfe = 1.0;
    let bed = f.bed(2.0);
    let tail = RATE as usize..2 * RATE as usize;
    let lfe = peak(&bed.channels[3][tail.clone()]);
    assert!((lfe - 1.0).abs() < 0.1, "50 Hz: {lfe}");
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    let hi = f.track(vec![tone(1000.0, 2.0)]);
    f.t(hi).pos.lfe = 1.0;
    let bed = f.bed(2.0);
    assert!(peak(&bed.channels[3][tail]) < 0.01);
    // A placed sound never reaches the LFE without a send.
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    f.track(vec![tone(50.0, 1.0)]);
    assert!(peak(&f.bed(1.0).channels[3]) < 1e-6);
}

fn amp(db: f32) -> EffectSlot {
    EffectSlot {
        position: None,
        sidechain: None,
        effect: "amplify".into(),
        values: vec![db],
        bypass: false,
        data: None,
        ext_id: None,
    }
}

#[test]
fn a_3d_bus_runs_its_effects_on_its_own_bed() {
    let mut f = Fixture::new(Some(SpaceLayout::Surround714));
    let src = f.dc(0.5);
    let bus = f.s.add_track_of(TrackKind::Bus);
    f.t(bus).spatial.room = true;
    f.t(bus).chain.push(amp(-6.0206));
    // The bus's own spot is ignored: its inputs are placed.
    f.t(bus).pos.x = 1.0;
    f.t(src).output = Some(bus);
    f.t(src).pos = SpacePos {
        x: -1.0,
        y: -1.0,
        z: 1.0,
        ..SpacePos::default()
    };
    let bed = f.bed(0.5);
    // Top rear left at half level, nothing elsewhere.
    assert!(
        (bed.channels[10][100] - 0.5).abs() < 1e-3,
        "{}",
        bed.channels[10][100]
    );
    for c in (0..12).filter(|c| *c != 10) {
        assert!(peak(&bed.channels[c]) < 1e-5, "speaker {c}");
    }
    // A send into it is placed by the source's spot too.
    f.t(src).output = None;
    f.t(src).sends.push(af2_core::Send {
        bus,
        level_db: 0.0,
        pre_fader: false,
        pan: 0.0,
        enabled: true,
        ext_id: None,
    });
    let bed = f.bed(0.5);
    assert!(
        (bed.channels[10][100] - 1.5).abs() < 1e-3,
        "direct plus half from the bus"
    );
    // Outside 3D Space it is a plain stereo bus.
    f.s.space = None;
    let st = render(f.program(), RATE, 0.0, 0.5);
    assert!(peak(&st.channels[0]) > 0.5);
}

#[test]
fn a_5_1_clip_in_7_1_4_plays_from_its_speakers() {
    let mut f = Fixture::new(Some(SpaceLayout::Surround714));
    let chans: Vec<Vec<f32>> = (0..6).map(|k| vec![0.1 * (k + 1) as f32; 800]).collect();
    let id = f.track(chans);
    // Its spot does not matter: the channels go to speakers.
    f.t(id).pos.x = 1.0;
    let bed = f.bed(0.1);
    let at = |c: usize| bed.channels[c][400];
    for (c, want) in [(0, 0.1), (1, 0.2), (2, 0.3), (4, 0.5), (5, 0.6)] {
        assert!((at(c) - want).abs() < 1e-4, "speaker {c}: {}", at(c));
    }
    // The LFE channel is on the LFE (inside its band filter: DC is cut).
    assert!(peak(&bed.channels[3]) > 0.01);
    for c in 6..12 {
        assert!(at(c).abs() < 1e-6, "speaker {c}");
    }
    // Folded to stereo when the file had its own channel mix.
    f.t(id).clips[0].props.fold_channels = true;
    let bed = f.bed(0.1);
    // Placed as a stereo source at the right of the front: nothing behind.
    assert!(bed.channels[1][400] > 0.05);
    assert!(bed.channels[4][400].abs() < 1e-6 && bed.channels[5][400].abs() < 1e-6);
}

#[test]
fn spread_reaches_the_back_of_the_room() {
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    let id = f.track(vec![tone(440.0, 1.0)]);
    f.t(id).pos.spread = 0.5;
    let bed = f.bed(1.0);
    let half = RATE as usize / 2;
    assert!(peak(&bed.channels[4][half..]) > 0.1);
    assert!(peak(&bed.channels[5][half..]) > 0.1);
    assert!(peak(&bed.channels[3]) < 1e-6);
}

#[test]
fn stereo_listening_folds_the_bed() {
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    f.s.monitor = af2_core::space::Monitor::StereoFold;
    let id = f.dc(0.5);
    f.t(id).pos.x = -1.0;
    let st = render(f.program(), RATE, 0.0, 0.5);
    assert!((st.channels[0][100] - 1.0).abs() < 1e-5);
    assert!(st.channels[1][100].abs() < 1e-6);
}

#[test]
fn bed_exports_have_their_layout_channels_and_order() {
    for (layout, n) in [
        (SpaceLayout::Stereo20, 2),
        (SpaceLayout::Surround51, 6),
        (SpaceLayout::Surround71, 8),
        (SpaceLayout::Surround512, 8),
        (SpaceLayout::Surround714, 12),
    ] {
        let mut f = Fixture::new(Some(layout));
        f.dc(0.1);
        assert_eq!(f.bed(0.1).num_channels(), n, "{layout:?}");
    }
    // Film order: a source on the left side wall lands on channel 4.
    let mut f = Fixture::new(Some(SpaceLayout::Surround714));
    let id = f.dc(0.1);
    f.t(id).pos = SpacePos {
        x: -1.0,
        y: 0.0,
        ..SpacePos::default()
    };
    assert!((f.bed(0.1).channels[6][100] - 1.0).abs() < 1e-5);
    let mut p = f.program();
    if let Program::Mix(m) = &mut p {
        m.set_bed_order(af2_space::pan::film_order(SpaceLayout::Surround714));
    }
    let film = render_bed(p, RATE, 0.0, 0.1);
    assert!((film.channels[4][100] - 1.0).abs() < 1e-5);
    assert!(film.channels[6][100].abs() < 1e-6);
}

#[test]
fn place_elements_lines_up_with_everything_else() {
    use af2_core::space::SpatializeMode;
    let rate = RATE as usize;
    let mut click = vec![0.0f32; rate];
    click[3000] = 1.0;
    // A session with one steered and one plain track: both clicks land
    // on the frame they were placed at, as without Place Elements.
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    let a = f.track(vec![click.clone(), click.clone()]);
    f.t(a).pos.spatialize = 1.0;
    f.t(a).pos.spatialize_mode = SpatializeMode::Steer;
    let b = f.track(vec![click.clone()]);
    f.t(b).pos.x = -1.0;
    let Program::Mix(m) = f.program() else {
        unreachable!()
    };
    assert_eq!(m.lead(), af2_space::steer::STEER_FRAME);
    let bed = f.bed(1.0);
    let peak_at = |c: usize| {
        (0..bed.frames())
            .max_by(|&i, &j| {
                bed.channels[c][i]
                    .abs()
                    .total_cmp(&bed.channels[c][j].abs())
            })
            .unwrap()
    };
    // The plain track on L, the steered one (centred) on C.
    assert_eq!(peak_at(0), 3000);
    assert_eq!(peak_at(2), 3000);
    // A render from part way in still has what comes right after its start.
    let from = 3000.0 / RATE as f64 - 0.01;
    let part = render_bed(f.program(), RATE, from, from + 0.1);
    let at = (0.01 * RATE as f64).round() as usize;
    // (The steered track spills a little onto L around its click.)
    assert!(
        (part.channels[0][at] - 1.0).abs() < 0.06,
        "{}",
        part.channels[0][at]
    );
    // Without a steered track there is no delay.
    f.t(a).pos.spatialize_mode = SpatializeMode::SideSpread;
    let Program::Mix(m) = f.program() else {
        unreachable!()
    };
    assert_eq!(m.lead(), 0);
}

/// 3D sessions as they were before 5.1 tracks had routing of their own:
/// a bit of everything, each with a name.
fn older_sessions() -> Vec<(&'static str, Fixture)> {
    let noise = |seed: u32, n: usize| -> Vec<f32> {
        let mut x = seed.wrapping_mul(2_654_435_761) | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as i32 as f32 / i32::MAX as f32) * 0.3
            })
            .collect()
    };
    let n = RATE as usize;
    let five = |s: u32| -> Vec<Vec<f32>> { (0..6).map(|k| noise(s + k, n)).collect() };
    let mut out = Vec::new();
    for layout in [SpaceLayout::Surround51, SpaceLayout::Surround714] {
        // Mono and stereo sources, spread, an LFE send, a 3D Bus and a
        // stereo bus with effects, sends to both.
        let mut f = Fixture::new(Some(layout));
        let a = f.track(vec![noise(1, n)]);
        f.t(a).pos = SpacePos {
            x: -0.4,
            y: 0.2,
            z: 0.5,
            lfe: 0.7,
            spread: 0.3,
            size: 0.2,
            ..SpacePos::default()
        };
        let b = f.track(vec![noise(2, n), noise(3, n)]);
        f.t(b).pos.spatialize = 0.5;
        f.t(b).volume_db = -4.0;
        let room = f.s.add_track_of(TrackKind::Bus);
        f.t(room).spatial.room = true;
        f.t(room).chain.push(amp(-3.0));
        f.t(room).volume_db = -2.0;
        let st = f.s.add_track_of(TrackKind::Bus);
        f.t(st).chain.push(amp(2.0));
        f.t(a).output = Some(room);
        for bus in [room, st] {
            f.t(b).sends.push(af2_core::Send {
                bus,
                level_db: -6.0,
                pre_fader: false,
                pan: 0.2,
                enabled: true,
                ext_id: None,
            });
        }
        out.push(("placed", f));
        // 5.1 clips: gain and fades, to the master, a 3D Bus and a stereo bus.
        let mut f = Fixture::new(Some(layout));
        let a = f.track(five(10));
        {
            let c = &mut f.t(a).clips[0];
            c.gain_db = -3.0;
            c.fade_in = 0.2;
            c.fade_out = 0.3;
        }
        f.t(a).volume_db = -5.0;
        let b = f.track(five(20));
        f.t(b).chain.push(amp(-2.0));
        let c = f.track(five(30));
        let d = f.track(five(40));
        f.t(d).clips[0].props.fold_channels = true;
        let room = f.s.add_track_of(TrackKind::Bus);
        f.t(room).spatial.room = true;
        f.t(room).chain.push(amp(-3.0));
        let st = f.s.add_track_of(TrackKind::Bus);
        f.t(b).output = Some(room);
        f.t(c).output = Some(st);
        out.push(("five one", f));
    }
    out
}

/// Writes every older session's bed and stereo fold to `AF2_RENDERS`, to
/// compare one build of the engine with another.
#[test]
#[ignore]
fn write_older_renders() {
    let dir = std::path::PathBuf::from(std::env::var("AF2_RENDERS").unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    for (k, (name, mut f)) in older_sessions().into_iter().enumerate() {
        let bed = f.bed(1.0);
        f.s.monitor = af2_core::space::Monitor::StereoFold;
        let fold = render(f.program(), RATE, 0.0, 1.0);
        f.s.monitor = af2_core::space::Monitor::Binaural;
        let ears = render(f.program(), RATE, 0.0, 1.0);
        for (what, b) in [("bed", bed), ("fold", fold), ("ears", ears)] {
            let mut bytes = Vec::new();
            for c in &b.channels {
                for i in 0..b.frames() {
                    bytes.extend(c[i].to_le_bytes());
                }
            }
            std::fs::write(dir.join(format!("{k}-{name}-{what}.f32")), bytes).unwrap();
        }
    }
}

// ------------------------------------------------ multichannel clips

/// A 5.1 track of steady values: 0.1 on L, 0.2 on R ... 0.6 on Rs, its LFE
/// unfiltered (as on every clip added now).
fn five(f: &mut Fixture, secs: f64) -> TrackId {
    let n = (secs * RATE as f64) as usize;
    let id = f.track((0..6).map(|k| vec![0.1 * (k + 1) as f32; n]).collect());
    f.t(id).clips[0].props.lfe_direct = true;
    id
}

/// What the speakers should play for [`five`] at gain `g`, in 5.1.
fn expect(bed: &AudioBuffer, at: usize, g: f32, what: &str) {
    for c in 0..6 {
        let want = 0.1 * (c + 1) as f32 * g;
        let got = bed.channels[c][at];
        assert!((got - want).abs() < 1e-4, "{what}: speaker {c} {got}, not {want}");
    }
}

fn send(bus: TrackId, pre: bool, pan: f32) -> af2_core::Send {
    af2_core::Send {
        bus,
        level_db: 0.0,
        pre_fader: pre,
        pan,
        enabled: true,
        ext_id: None,
    }
}

fn room(f: &mut Fixture) -> TrackId {
    let b = f.s.add_track_of(TrackKind::Bus);
    f.t(b).spatial.room = true;
    b
}

const HALF: f32 = -6.0206;

#[test]
fn a_5_1_track_keeps_its_speakers_into_a_3d_bus() {
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    let a = five(&mut f, 0.5);
    let bus = room(&mut f);
    f.t(bus).chain.push(amp(HALF));
    f.t(a).output = Some(bus);
    expect(&f.bed(0.5), 2000, 0.5, "output");
    f.t(bus).volume_db = HALF;
    f.t(a).polarity = true;
    expect(&f.bed(0.5), 2000, -0.25, "bus fader, polarity");
    f.t(a).polarity = false;
    f.t(bus).volume_db = 0.0;
    // Sends: after the fader it follows it, before the fader it does not.
    f.t(a).output = None;
    f.t(a).volume_db = HALF;
    f.t(a).sends = vec![send(bus, false, 0.0)];
    expect(&f.bed(0.5), 2000, 0.5 + 0.25, "post send");
    f.t(a).sends = vec![send(bus, true, 0.0)];
    expect(&f.bed(0.5), 2000, 0.5 + 0.5, "pre send");
    f.t(a).mute = true;
    expect(&f.bed(0.5), 2000, 0.0, "muted");
    f.t(a).mute = false;
    // Panned left: the right speakers leave the send, the center stays.
    f.t(a).volume_db = 0.0;
    f.t(a).sends = vec![send(bus, false, -1.0)];
    let bed = f.bed(0.5);
    for (c, g) in [(0, 1.5), (1, 1.0), (2, 1.5), (3, 1.5), (4, 1.5), (5, 1.0)] {
        let want = 0.1 * (c + 1) as f32 * g;
        assert!((bed.channels[c][2000] - want).abs() < 1e-4, "speaker {c}");
    }
    // Soloing the bus keeps its feeder; soloing another track drops both.
    f.t(a).sends.clear();
    f.t(a).output = Some(bus);
    f.t(bus).solo = true;
    expect(&f.bed(0.5), 2000, 0.5, "bus solo");
    f.t(bus).solo = false;
    let other = f.dc(0.1);
    f.t(other).solo = true;
    expect(&f.bed(0.5), 2000, 0.0, "another solo");
}

#[test]
fn a_5_1_track_folds_into_a_stereo_bus() {
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    let a = five(&mut f, 0.5);
    let bus = f.s.add_track_of(TrackKind::Bus);
    f.t(bus).chain.push(amp(HALF));
    let h = std::f32::consts::FRAC_1_SQRT_2;
    let (l, r) = (0.1 + 0.3 * h + 0.5, 0.2 + 0.3 * h + 0.6);
    for by_send in [false, true] {
        f.t(a).output = (!by_send).then_some(bus);
        f.t(a).sends = if by_send { vec![send(bus, false, 0.0)] } else { vec![] };
        let bed = f.bed(0.5);
        let own = if by_send { 1.0 } else { 0.0 };
        // The bus is a stereo source at the front, as wide as the front pair.
        assert!((bed.channels[0][2000] - 0.1 * own - l * 0.5).abs() < 1e-3);
        assert!((bed.channels[1][2000] - 0.2 * own - r * 0.5).abs() < 1e-3);
        assert!((bed.channels[4][2000] - 0.5 * own).abs() < 1e-4);
    }
}

#[test]
fn a_3d_bus_goes_where_it_is_sent() {
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    let a = five(&mut f, 0.5);
    let one = room(&mut f);
    let two = room(&mut f);
    f.t(two).chain.push(amp(HALF));
    f.t(a).output = Some(one);
    f.t(one).output = Some(two);
    expect(&f.bed(0.5), 2000, 0.5, "3D Bus into 3D Bus");
    f.t(one).output = None;
    f.t(one).sends = vec![send(two, false, 0.0)];
    expect(&f.bed(0.5), 2000, 1.5, "3D Bus sending to a 3D Bus");
}

#[test]
fn a_5_1_track_follows_its_lanes_and_its_clips() {
    use af2_core::automation::{Curve, Lane, LanePoint as P, LaneTarget};
    let lane = |target, a: f64, b: f64| {
        let mut l = Lane::new(target);
        for (time, value) in [(0.0, a), (1.0, b)] {
            l.points.push(P {
                time,
                value,
                curve: Curve::Linear,
            });
        }
        l
    };
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    let a = five(&mut f, 1.0);
    let half = RATE as usize / 2;
    f.t(a).lanes = vec![lane(LaneTarget::Volume, 0.0, -12.0412)];
    expect(&f.bed(1.0), half, 0.5, "volume lane");
    f.t(a).lanes.clear();
    f.t(a).clips[0].props.lanes = vec![lane(LaneTarget::Volume, 0.0, -12.0412)];
    expect(&f.bed(1.0), half, 0.5, "clip volume lane");
    f.t(a).clips[0].props.lanes = vec![lane(LaneTarget::Pan, 1.0, 1.0)];
    let bed = f.bed(1.0);
    for (c, g) in [(0, 0.0), (1, 1.0), (2, 1.0), (3, 1.0), (4, 0.0), (5, 1.0)] {
        let want = 0.1 * (c + 1) as f32 * g;
        assert!((bed.channels[c][half] - want).abs() < 1e-4, "clip pan, {c}");
    }
    f.t(a).clips[0].props.lanes.clear();
    // The clip's own effects, and a lane on one.
    let mut slot = amp(HALF);
    slot.ext_id = Some("s".into());
    f.t(a).clips[0].props.chain = vec![slot.clone()];
    expect(&f.bed(1.0), half, 0.5, "clip effect");
    f.t(a).clips[0].props.chain.clear();
    f.t(a).chain = vec![slot];
    f.t(a).lanes = vec![lane(
        LaneTarget::Effect {
            slot: "s".into(),
            param: 0,
            key: None,
        },
        0.0,
        -12.0412,
    )];
    let bed = f.bed(1.0);
    let got = bed.channels[4][half];
    assert!((got - 0.25).abs() < 0.01, "effect lane: {got}");
    // Fades and clip gain.
    f.t(a).chain.clear();
    f.t(a).lanes.clear();
    f.t(a).clips[0].gain_db = HALF;
    f.t(a).clips[0].fade_in = 1.0;
    expect(&f.bed(1.0), half, 0.25, "fade and clip gain");
}

#[test]
fn a_mute_ramps_instead_of_cutting() {
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    five(&mut f, 1.0);
    let Program::Mix(mut m) = f.program() else {
        unreachable!()
    };
    let n = crate::BLOCK;
    let dt = 1.0 / RATE as f64;
    let mut out = vec![0.0f32; n * 6];
    m.render(0.0, dt, n, &mut out, true);
    let mut last = out[(n - 1) * 6 + 5];
    assert!((last - 0.6).abs() < 1e-5);
    m.tracks[0].audible = false;
    m.render(n as f64 * dt, dt, n, &mut out, true);
    for i in 0..n {
        let v = out[i * 6 + 5];
        assert!((v - last).abs() < 0.01, "a step at {i}");
        last = v;
    }
    assert!(last.abs() < 1e-5);
}

#[test]
fn channels_play_from_the_speakers_they_are_given() {
    use af2_core::session::SpeakerSend;
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    let a = five(&mut f, 0.5);
    let film = &af2_space::channels::orders(6)[1].1;
    let map: Vec<SpeakerSend> = film
        .iter()
        .map(|n| SpeakerSend {
            to: n.clone(),
            level: 1.0,
        })
        .collect();
    f.t(a).clips[0].props.speakers = Some(map.clone());
    let bed = f.bed(0.5);
    // L C R Ls Rs LFE in the file.
    for (c, want) in [(0, 0.1), (2, 0.2), (1, 0.3), (4, 0.4), (5, 0.5), (3, 0.6)] {
        assert!((bed.channels[c][2000] - want).abs() < 1e-5, "speaker {c}");
    }
    // Level, polarity and off.
    let mut odd = map.clone();
    odd[0].level = -0.5;
    odd[1].to.clear();
    f.t(a).clips[0].props.speakers = Some(odd);
    let bed = f.bed(0.5);
    assert!((bed.channels[0][2000] + 0.05).abs() < 1e-5);
    assert!(bed.channels[2][2000].abs() < 1e-6);
    // With 3D off the same routing says how it folds: as the WAV order
    // file of the same sound does.
    f.t(a).clips[0].props.speakers = Some(map);
    f.s.space = None;
    let film = render(f.program(), RATE, 0.0, 0.5);
    let mut g = Fixture::new(None);
    g.track(
        [0.1, 0.3, 0.2, 0.6, 0.4, 0.5]
            .iter()
            .map(|v| vec![*v; 4000])
            .collect(),
    );
    let wav = render(g.program(), RATE, 0.0, 0.5);
    for c in 0..2 {
        assert!((film.channels[c][2000] - wav.channels[c][2000]).abs() < 1e-6);
    }
}

#[test]
fn a_bed_put_back_on_a_track_gives_the_same_bed() {
    for layout in SpaceLayout::ALL {
        let n = af2_space::speakers(layout).len();
        let mut src = Fixture::new(Some(layout));
        let a = src.track(vec![tone(50.0, 1.0)]);
        src.t(a).pos = SpacePos {
            x: 0.3,
            y: -0.4,
            z: 0.3,
            lfe: 1.0,
            ..SpacePos::default()
        };
        let bed = src.bed(1.0);
        for through_bus in [false, true] {
            let mut f = Fixture::new(Some(layout));
            let t = f.track(bed.channels.iter().map(|c| c.to_vec()).collect());
            let mask = af2_space::pan::channel_mask(layout);
            let names = af2_space::channels::names(n, Some(mask));
            let p = &mut f.t(t).clips[0].props;
            p.lfe_direct = true;
            p.speakers = Some(
                names
                    .into_iter()
                    .map(|to| af2_core::session::SpeakerSend { to, level: 1.0 })
                    .collect(),
            );
            if through_bus && n > 2 {
                let b = room(&mut f);
                f.t(t).output = Some(b);
            }
            let back = f.bed(1.0);
            for c in 0..n {
                for i in 0..bed.frames() {
                    // (The clip's place in its file is worked out in
                    // seconds: a hair off a whole sample, far under what
                    // 32-bit files hold beside these levels.)
                    let d = (bed.channels[c][i] - back.channels[c][i]).abs();
                    let most = if n == 2 { 1e-6 } else { 1e-8 };
                    assert!(d <= most, "{layout:?} bus {through_bus} channel {c} frame {i}: {d}");
                }
            }
        }
    }
}

#[test]
fn an_older_clips_lfe_keeps_its_filter_beside_a_new_ones() {
    // 1 kHz in the LFE channel of two clips, one from an older session.
    let clip = |f: &mut Fixture, direct: bool| {
        let mut ch = vec![vec![0.0f32; RATE as usize]; 6];
        ch[3] = tone(1000.0, 1.0);
        let id = f.track(ch);
        f.t(id).clips[0].props.lfe_direct = direct;
        id
    };
    let level = |f: &Fixture| peak(&f.bed(1.0).channels[3][RATE as usize / 2..]);
    for (old, new, want) in [(true, false, 0.0), (false, true, 1.0), (true, true, 1.0)] {
        for bus in [false, true] {
            let mut f = Fixture::new(Some(SpaceLayout::Surround51));
            let mut ids = Vec::new();
            if old {
                ids.push(clip(&mut f, false));
            }
            if new {
                ids.push(clip(&mut f, true));
            }
            if ids.len() == 2 && !bus {
                // Both on one track, one after the other.
                let second = f.t(ids[1]).clips.remove(0);
                f.t(ids[0]).clips.push(second);
                f.t(ids[0]).clips[1].start = 1.0;
                let bed = f.bed(2.0);
                let r = RATE as usize;
                assert!(peak(&bed.channels[3][r / 2..r - 100]) < 0.01);
                assert!(peak(&bed.channels[3][r + r / 2..]) > 0.99);
                continue;
            }
            if bus {
                let b = room(&mut f);
                for id in &ids {
                    f.t(*id).output = Some(b);
                }
            }
            let got = level(&f);
            assert!((got - want).abs() < 0.01, "{old} {new} bus {bus}: {got}");
        }
    }
}

#[test]
fn a_5_1_track_stays_in_step_with_late_effects() {
    let click = |ch: usize| {
        let mut v = vec![vec![0.0f32; RATE as usize]; ch];
        v[ch - 1][3000] = 0.5;
        v
    };
    let late = |bypass: bool| {
        let mut e = af2_dsp::effects::Effect::from_id("limiter").unwrap().defaults();
        e[0] = 0.0;
        EffectSlot {
            effect: "limiter".into(),
            values: e,
            bypass,
            ..amp(0.0)
        }
    };
    let at = |b: &AudioBuffer, c: usize| {
        (0..b.frames())
            .max_by(|&i, &j| b.channels[c][i].abs().total_cmp(&b.channels[c][j].abs()))
            .unwrap()
    };
    // On the 5.1 track, on another track, on a 3D Bus it feeds.
    for bypass in [false, true] {
        for place in 0..3 {
            let mut f = Fixture::new(Some(SpaceLayout::Surround51));
            let a = f.track(click(6));
            let b = f.track(click(1));
            f.t(b).pos.x = -1.0;
            let bus = room(&mut f);
            match place {
                0 => f.t(a).chain.push(late(bypass)),
                1 => f.t(b).chain.push(late(bypass)),
                _ => {
                    f.t(bus).chain.push(late(bypass));
                    f.t(a).output = Some(bus);
                }
            }
            let bed = f.bed(1.0);
            assert_eq!((at(&bed, 5), at(&bed, 0)), (3000, 3000), "{place} {bypass}");
        }
    }
}

#[test]
fn a_5_1_track_shows_its_level_and_keys_a_sidechain() {
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    let a = five(&mut f, 0.5);
    let bus = room(&mut f);
    f.t(a).output = Some(bus);
    // A track ducked by the 5.1 one.
    let d = f.dc(0.5);
    f.t(d).pos.x = -1.0;
    let mut comp = EffectSlot {
        effect: "compressor".into(),
        values: af2_dsp::effects::Effect::from_id("compressor").unwrap().defaults(),
        ..amp(0.0)
    };
    comp.values[0] = -40.0;
    comp.values[1] = 20.0;
    comp.sidechain = Some(a);
    f.t(d).chain.push(comp.clone());
    let Program::Mix(mut m) = f.program() else {
        unreachable!()
    };
    let n = crate::BLOCK;
    let dt = 1.0 / RATE as f64;
    let mut out = vec![0.0f32; n * 6];
    m.render(0.0, dt, n, &mut out, true);
    let (i, o) = m.tracks[0].meter.take();
    assert!((i - 0.6).abs() < 1e-5 && (o - 0.6).abs() < 1e-5, "{i} {o}");
    let (_, o) = m.tracks[1].meter.take();
    assert!((o - 0.6).abs() < 1e-5, "the 3D Bus: {o}");
    assert!(out[(n - 1) * 6] < 0.1 + 0.3, "ducked: {}", out[(n - 1) * 6]);
    // And the other way: another track turns the 5.1 one down.
    f.t(d).chain.clear();
    comp.sidechain = Some(d);
    f.t(a).chain.push(comp);
    let bed = f.bed(0.5);
    assert!(bed.channels[5][3500] < 0.2, "{}", bed.channels[5][3500]);
}

#[test]
fn a_stretched_5_1_clip_is_ready_in_a_render() {
    use af2_core::session::{StretchKind, StretchMode};
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    let mut ch = vec![vec![0.0f32; RATE as usize]; 6];
    ch[4] = tone(220.0, 1.0);
    let a = f.track(ch);
    let c = &mut f.t(a).clips[0];
    c.props.stretch.mode = StretchMode::Rendered;
    c.props.stretch.kind = StretchKind::Monophonic;
    c.props.stretch.pitch = 12.0;
    let bed = f.bed(1.0);
    let x = &bed.channels[4][2000..6000];
    let ups = x.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
    // An octave up: about 220 crossings in half a second.
    assert!((200..240).contains(&ups), "{ups}");
    assert!(peak(&bed.channels[0]) < 1e-3);
}

/// A multichannel clip streamed from disk (a pre-rendered 5.1 track) is the
/// same clip in memory, with no frame lost where its pieces meet.
#[test]
fn a_streamed_5_1_clip_plays_every_frame() {
    let mut f = Fixture::new(Some(SpaceLayout::Surround51));
    let chans: Vec<Vec<f32>> = (0..6).map(|k| tone(60.0 + 110.0 * k as f64, 2.0)).collect();
    let id = f.track(chans.clone());
    let clip = &mut f.t(id).clips[0];
    clip.start = 0.123_456_7;
    clip.offset = 0.000_333;
    clip.length = 1.5;
    let (m, secs) = (clip.media, 2.0);
    let want = f.bed(secs);
    let (frames, chunk) = (chans[0].len(), 4_000);
    let stream = crate::disk::DiskStream::open(
        RATE,
        6,
        frames,
        chunk,
        Box::new(move |k| {
            let (a, b) = (k * chunk, ((k + 1) * chunk).min(frames));
            Some(chans.iter().map(|ch| ch[a..b].to_vec()).collect())
        }),
    )
    .unwrap();
    f.bufs.insert(m, crate::disk::stand_in(&stream));
    let got = f.bed(secs);
    for c in 0..6 {
        for i in 0..want.frames() {
            let d = (want.channels[c][i] - got.channels[c][i]).abs();
            assert!(d < 1e-6, "channel {c} frame {i}: {d}");
        }
    }
}
