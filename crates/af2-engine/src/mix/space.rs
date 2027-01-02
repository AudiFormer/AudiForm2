// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The 3D Space parts of the mix graph.
//!
//! * Placing: each track or bus that reaches the master (or a 3D Bus) is
//!   put on the speaker bed after its chain and fader, by its spot
//!   (`af2_space::Placement`). Gains glide from the last block's to this
//!   block's across the block, so a moving source never clicks. Spread
//!   and Spatialize add decorrelated copies (main output only).
//! * Spot automation: once per block, at its middle.
//! * 3D Buses: their inputs are placed on their own bed; their effects
//!   run on every speaker; the fader goes on; the bed joins the master's.
//! * Multichannel clips: each channel straight to its speaker by name
//!   (`af2_space::channels`), on a bed of the track's own, through the
//!   track's effects on every speaker, then its fader.
//! * Both go out as any strip does: fader and lanes, ramps, sends, delay
//!   compensation; onto the master's or a 3D Bus's speakers, or folded
//!   into a stereo bus.
//! * The low-frequency channel's band filter (on the LFE sends; a file's
//!   own LFE channel goes round it, see `ClipProps::lfe_direct`), and
//!   per-speaker meters.

use af2_core::space::{SpaceLane, SpaceLayout, SpacePos, SpatializeMode};
use af2_dsp::wide::{build_wide_chain, WideChain, WideDelay};
use af2_space::diffuse::Diffuser;
use af2_space::steer::Steer;
use af2_space::{Placement, MAX_SPEAKERS};

use super::{
    apply_fx_lanes_to, clip_gain, fx_lanes_take, peak_into, FxLane, KeyTap, Mix, MixClip, MixTrack,
    RackLanes, RackMeter, StripAuto, TrackPtr, BLOCK, FX_STEP,
};
use af2_core::session::balance;

/// A track's or bus's place in the room, with its ramp and field state.
pub struct TrackPlace {
    layout: SpaceLayout,
    stereo: bool,
    pos: SpacePos,
    lanes: Vec<SpaceLane>,
    pub target: Placement,
    prev: Placement,
    /// No block played since it was built or reset: start where it is
    /// rather than gliding in.
    fresh: bool,
    diffuser: Box<Diffuser>,
    /// Place Elements, for a source set to it in a session built with it.
    steer: Option<Box<Steer>>,
    /// The session's Place Elements delay on everything placed (so the
    /// steered and the plain sound line up): None when nothing steers.
    hold: Option<Box<Hold>>,
}

/// A source's sound held back by the Place Elements frame.
pub struct Hold {
    ring_l: Vec<f32>,
    ring_r: Vec<f32>,
    at: usize,
    l: Vec<f32>,
    r: Vec<f32>,
    /// This block's held sound is ready (the track may be placed twice:
    /// its output and a send).
    ready: bool,
}

impl Hold {
    fn new(frames: usize) -> Hold {
        Hold {
            ring_l: vec![0.0; frames],
            ring_r: vec![0.0; frames],
            at: 0,
            l: vec![0.0; BLOCK],
            r: vec![0.0; BLOCK],
            ready: false,
        }
    }

    fn fill(&mut self, l: &[f32], r: &[f32], n: usize) {
        if self.ready {
            return;
        }
        let len = self.ring_l.len();
        for i in 0..n {
            self.l[i] = std::mem::replace(&mut self.ring_l[self.at], l[i]);
            self.r[i] = std::mem::replace(&mut self.ring_r[self.at], r[i]);
            self.at = (self.at + 1) % len;
        }
        self.ready = true;
    }

    fn clear(&mut self) {
        self.ring_l.fill(0.0);
        self.ring_r.fill(0.0);
        self.ready = false;
    }
}

/// Whether a session needs the Place Elements delay: a placed stereo
/// source is set to it.
pub fn session_steers(session: &af2_core::Session) -> bool {
    session.space.is_some()
        && session.tracks.iter().any(|t| {
            !(t.kind == af2_core::TrackKind::Bus && t.spatial.room)
                && t.pos.spatialize_mode == SpatializeMode::Steer
                && t.spatial.stereo != Some(false)
        })
}

impl TrackPlace {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        layout: SpaceLayout,
        pos: SpacePos,
        lanes: Vec<SpaceLane>,
        stereo: bool,
        rate: u32,
        k: usize,
        lead: usize,
    ) -> TrackPlace {
        let lanes: Vec<SpaceLane> = lanes
            .into_iter()
            .filter(|l| l.enabled && !l.points.is_empty())
            .collect();
        let steer = (lead > 0 && stereo && pos.spatialize_mode == SpatializeMode::Steer)
            .then(|| Box::new(Steer::new(layout, rate, k as u64 + 1)));
        let target = compute(layout, &pos, stereo, steer.is_some());
        TrackPlace {
            layout,
            stereo,
            pos,
            lanes,
            target,
            prev: target,
            fresh: true,
            diffuser: Box::new(Diffuser::new(rate, k)),
            steer,
            hold: (lead > 0).then(|| Box::new(Hold::new(lead))),
        }
    }

    /// A new spot (dragged live). No allocation.
    pub fn set_pos(&mut self, pos: SpacePos) {
        self.pos = pos;
        self.target = compute(self.layout, &pos, self.stereo, self.steer.is_some());
    }

    /// Moves automated values to time `t`.
    fn automate(&mut self, t: f64) {
        if !self.lanes.is_empty() {
            let p = self.pos.at_time(&self.lanes, t);
            self.target = compute(self.layout, &p, self.stereo, self.steer.is_some());
        }
        if std::mem::take(&mut self.fresh) {
            self.prev = self.target;
        }
    }

    fn reset(&mut self) {
        self.diffuser.clear();
        self.fresh = true;
        if let Some(s) = &mut self.steer {
            s.reset();
        }
        if let Some(h) = &mut self.hold {
            h.clear();
        }
    }

    /// Adds `n` frames of `l`/`r` (times `gain`) to interleaved `bed`
    /// (`ch` wide), gliding from the last block's gains. `field` adds
    /// Spread and Spatialize.
    #[allow(clippy::too_many_arguments)]
    fn place(
        &mut self,
        l: &[f32],
        r: &[f32],
        n: usize,
        bed: &mut [f32],
        ch: usize,
        lfe: Option<usize>,
        field: bool,
        gain: f32,
    ) {
        let (a, b) = (self.prev, self.target);
        let moving = a != b;
        let steering = field && self.steer.is_some() && (a.steer > 0.0 || b.steer > 0.0);
        let field = field && (a.has_field() || b.has_field());
        let mut cur = b;
        let width = ch.min(MAX_SPEAKERS);
        // Place Elements hears the sound as it is (it adds its own frame
        // of delay); everything else is held back by that frame.
        let (raw_l, raw_r) = (l, r);
        let (l, r) = match self.hold.as_deref_mut() {
            Some(h) => {
                h.fill(raw_l, raw_r, n);
                (&h.l[..n], &h.r[..n])
            }
            None => (raw_l, raw_r),
        };
        let mut steered = [0.0f32; MAX_SPEAKERS];
        for i in 0..n {
            let (x, y) = (l[i] * gain, r[i] * gain);
            if moving {
                lerp_into(&a, &b, (i + 1) as f32 / n as f32, &mut cur);
            }
            if steering {
                if let Some(st) = self.steer.as_deref_mut() {
                    st.run(raw_l[i] * gain, raw_r[i] * gain, &mut steered[..width]);
                    let frame = &mut bed[i * ch..(i + 1) * ch];
                    for (o, v) in frame[..width].iter_mut().zip(&steered) {
                        *o += v * cur.steer;
                    }
                }
            }
            let frame = &mut bed[i * ch..(i + 1) * ch];
            for ((o, gl), gr) in frame[..width].iter_mut().zip(&cur.bed[0]).zip(&cur.bed[1]) {
                *o += x * gl + y * gr;
            }
            if let Some(lc) = lfe {
                frame[lc] += (x + y) * cur.lfe;
            }
            if field {
                self.diffuser.run(x, y, &cur, &mut frame[..width]);
            }
        }
    }
}

/// The placement for a spot. A source set to Place Elements in a mix
/// built without it (it was switched on since) plays from its spot as if
/// Spatialize were off until the mix is rebuilt.
fn compute(layout: SpaceLayout, pos: &SpacePos, stereo: bool, steer: bool) -> Placement {
    let mut p = *pos;
    if p.spatialize_mode == SpatializeMode::Steer && !steer {
        p.spatialize = 0.0;
    }
    Placement::new(layout, &p, stereo)
}

fn lerp_into(a: &Placement, b: &Placement, f: f32, out: &mut Placement) {
    let mix = |x: f32, y: f32| x + (y - x) * f;
    for s in 0..2 {
        for c in 0..MAX_SPEAKERS {
            out.bed[s][c] = mix(a.bed[s][c], b.bed[s][c]);
        }
    }
    for c in 0..MAX_SPEAKERS {
        out.spread[c] = mix(a.spread[c], b.spread[c]);
        out.side[c] = mix(a.side[c], b.side[c]);
    }
    out.lfe = mix(a.lfe, b.lfe);
    out.steer = mix(a.steer, b.steer);
    out.center = mix(
        if a.center_channel == b.center_channel {
            a.center
        } else {
            0.0
        },
        b.center,
    );
}

/// A 3D Bus's own bed and its effects on every speaker.
pub struct RoomBed {
    pub chain: WideChain,
    bed: Vec<f32>,
    /// A file's own LFE channel reaches it: the LFE sends are filtered
    /// here, before the effects, and the sum goes on unfiltered. (Else
    /// its low end is filtered with the master's, as it always was.)
    direct: bool,
    /// The low end that is not to be filtered, one value per frame.
    pass: Vec<f32>,
    lfe_filter: af2_space::lfe::LfeFilter,
    plug_last: Vec<f64>,
}

/// A clip whose channels play from their speakers.
pub struct FeedClip {
    pub clip: MixClip,
    /// Per file channel: gain per speaker.
    pub gains: Vec<af2_space::Gains>,
    /// The clip's own effects, on every file channel.
    pub fx: Option<Box<WideClipFx>>,
    /// On a track where another clip's LFE goes unfiltered, this one's is
    /// filtered on its own: the file channels that are its LFE.
    lfe: Option<Box<(af2_space::lfe::LfeFilter, Vec<usize>)>>,
}

/// A clip's own effects on the channels of its file (as
/// [`super::ClipFx`] is on a stereo clip).
pub struct WideClipFx {
    pub chain: WideChain,
    pub meter: std::sync::Arc<RackMeter>,
    lanes: Vec<FxLane>,
    plug: Vec<super::PlugLane>,
    rack: RackLanes,
    /// The chain's latency: the clip is read this far ahead.
    lat: usize,
    running: bool,
    quiet: f64,
    rung: f64,
}

impl WideClipFx {
    /// The rack of `c` over channels named `names`; None without one.
    fn new(c: &af2_core::Clip, rate: u32, names: &[String]) -> Option<Box<WideClipFx>> {
        let slots = &c.props.chain;
        if slots.is_empty() {
            return None;
        }
        let mut chain = build_wide_chain(slots, rate, names, BLOCK).steady();
        chain.set_rack(&c.props.rack);
        Some(Box::new(WideClipFx {
            lat: chain.latency(),
            chain,
            meter: Default::default(),
            lanes: super::clip_fx_lanes(c),
            plug: super::clip_plug_lanes(c),
            rack: RackLanes::of(&c.props.lanes),
            running: false,
            quiet: 0.0,
            rung: 0.0,
        }))
    }

    pub fn set(&mut self, slot: usize, vals: &[f32]) {
        self.chain.set(slot, vals);
        fx_lanes_take(&mut self.lanes, slot, vals);
    }
}

/// A track's multichannel clips, on a bed of its own.
pub struct TrackFeed {
    pub clips: Vec<FeedClip>,
    /// The track's effects, on every speaker.
    pub chain: WideChain,
    bed: Vec<f32>,
    /// One clip's channels (interleaved) for a block.
    scratch: Vec<f32>,
    /// Its LFE goes out unfiltered.
    direct: bool,
    /// Holds its clips back to the strip's input time, plus whatever the
    /// stereo chain is later than this one.
    in_delay: WideDelay,
    /// The Place Elements delay (interleaved ring), when the session has it.
    hold: Vec<f32>,
    hold_at: usize,
    plug_last: Vec<f64>,
}

/// How a strip's speakers (its multichannel clips, or a 3D Bus's bed) go
/// out: their delays on the output and on each send.
#[derive(Default)]
pub struct WideOut {
    main: WideDelay,
    sends: Vec<WideDelay>,
}

/// Everything 3D about one track of the mix.
pub struct TrackSpaceMix {
    /// None for a 3D Bus (not placed itself).
    pub place: Option<TrackPlace>,
    pub room: Option<RoomBed>,
    pub feed: Option<TrackFeed>,
    pub out: WideOut,
}

impl TrackSpaceMix {
    /// Its speakers' sound this block (after the effects), and whether
    /// its LFE goes round the band filter.
    fn wide(&self) -> Option<(&[f32], bool)> {
        match (&self.room, &self.feed) {
            (Some(r), _) => Some((&r.bed, r.direct)),
            (_, Some(f)) => Some((&f.bed, f.direct)),
            _ => None,
        }
    }

    fn is_wide(&self) -> bool {
        self.room.is_some() || self.feed.is_some()
    }
}

/// Builds a track's 3D parts. `wide` are its clips of more than two
/// channels that play from their speakers.
#[allow(clippy::too_many_arguments)]
pub fn for_track(
    layout: SpaceLayout,
    t: &af2_core::Track,
    wide: Vec<(MixClip, &af2_core::Clip)>,
    stereo: bool,
    rate: u32,
    k: usize,
    lead: usize,
) -> Box<TrackSpaceMix> {
    let names = bed_names(layout);
    let ch = names.len();
    let room = (t.kind == af2_core::TrackKind::Bus && t.spatial.room).then(|| RoomBed {
        chain: {
            let mut c = build_wide_chain(&t.chain, rate, &names, BLOCK).steady();
            c.set_rack(&t.rack);
            c
        },
        bed: vec![0.0; BLOCK * ch],
        direct: false,
        pass: vec![0.0; BLOCK],
        lfe_filter: af2_space::lfe::LfeFilter::new(rate),
        plug_last: vec![f64::NAN; t.lanes.len()],
    });
    // An Audiform session says whether the track is a pair or a point.
    let stereo = t.spatial.stereo.unwrap_or(stereo);
    let place = room.is_none().then(|| {
        TrackPlace::new(
            layout,
            t.pos,
            t.spatial.lanes.clone(),
            stereo,
            rate,
            k,
            lead,
        )
    });
    // One clip's own LFE unfiltered makes the track's so.
    let direct = wide.iter().any(|(_, c)| c.props.lfe_direct);
    let most = wide.iter().map(|(m, _)| m.buf.num_channels()).max();
    let feed = (!wide.is_empty()).then(|| TrackFeed {
        scratch: vec![0.0; BLOCK * most.unwrap_or(0)],
        direct,
        in_delay: WideDelay::default(),
        plug_last: vec![f64::NAN; t.lanes.len()],
        clips: wide
            .into_iter()
            .map(|(clip, c)| {
                let n = clip.buf.num_channels();
                let chans = af2_space::channels::routed(n, c.props.speakers.as_deref());
                let names: Vec<String> = chans.iter().map(|c| c.to.clone()).collect();
                let gains = af2_space::channels::targets(layout, &names)
                    .iter()
                    .zip(&chans)
                    .map(|(t, c)| t.gains().map(|g| g * c.level))
                    .collect();
                let lfe: Vec<usize> = (0..n).filter(|k| names[*k] == "LFE").collect();
                FeedClip {
                    fx: WideClipFx::new(c, rate, &names),
                    lfe: (direct && !c.props.lfe_direct && !lfe.is_empty())
                        .then(|| Box::new((af2_space::lfe::LfeFilter::new(rate), lfe))),
                    clip,
                    gains,
                }
            })
            .collect(),
        chain: {
            let mut c = build_wide_chain(&t.chain, rate, &names, BLOCK).steady();
            c.set_rack(&t.rack);
            c
        },
        bed: vec![0.0; BLOCK * ch],
        hold: vec![0.0; lead * ch],
        hold_at: 0,
    });
    Box::new(TrackSpaceMix {
        place,
        room,
        feed,
        out: WideOut::default(),
    })
}

/// Which 3D Buses an unfiltered LFE reaches (through other 3D Buses too):
/// they filter their LFE sends themselves. `routes` are the kept edges.
pub(super) fn plan_lfe(tracks: &mut [MixTrack], routes: &[(usize, usize)]) {
    let mut todo: Vec<usize> = (0..tracks.len())
        .filter(|&i| {
            let feed = tracks[i].sp.as_ref().and_then(|s| s.feed.as_ref());
            feed.is_some_and(|f| f.direct)
        })
        .collect();
    while let Some(i) = todo.pop() {
        for &(_, b) in routes.iter().filter(|e| e.0 == i) {
            if let Some(r) = tracks[b].sp.as_deref_mut().and_then(|s| s.room.as_mut()) {
                if !std::mem::replace(&mut r.direct, true) {
                    todo.push(b);
                }
            }
        }
    }
}

/// The delays of a strip's speakers, as `align` worked them out for its
/// stereo sound: into the strip, out on its output and on each send.
/// `wide_to[k]` says whether route `k` (the output first) ends on
/// speakers. Allocates.
pub(super) fn align_wide(
    t: &mut MixTrack,
    channels: usize,
    main: usize,
    sends: &[usize],
    wide_to: &[bool],
) {
    let (in_t, lat) = (t.in_t, t.chain.latency());
    let Some(sp) = t.sp.as_deref_mut().filter(|s| s.is_wide()) else {
        return;
    };
    if let Some(f) = &mut sp.feed {
        let more = lat.saturating_sub(f.chain.latency());
        f.in_delay = WideDelay::new(in_t + more, channels);
    }
    let width = |k: usize| if wide_to[k] { channels } else { 2 };
    sp.out = WideOut {
        main: WideDelay::new(main, width(0)),
        sends: sends
            .iter()
            .enumerate()
            .map(|(k, d)| WideDelay::new(*d, width(k + 1)))
            .collect(),
    };
}

pub fn bed_names(layout: SpaceLayout) -> Vec<String> {
    af2_space::speakers(layout)
        .iter()
        .map(|s| s.name.to_string())
        .collect()
}

/// Whether clip `c` of a 3D session plays each channel from its speaker.
pub fn plays_to_speakers(c: &af2_core::Clip, channels: usize) -> bool {
    channels > 2 && !c.props.fold_channels
}

/// Runs a chain on `n` frames of `bed` as `super::run_chain` runs a
/// strip's: its lanes and its keys (already in `taps`) go to every
/// speaker. `tin` is the timeline time of its first frame.
#[allow(clippy::too_many_arguments)]
fn run_wide(
    chain: &mut WideChain,
    bed: &mut [f32],
    n: usize,
    auto: Option<&mut StripAuto>,
    plug_last: &mut [f64],
    taps: &[Option<KeyTap>],
    meter: &RackMeter,
    tin: f64,
    dt: f64,
) {
    let ch = chain.channels();
    let bed = &mut bed[..n * ch];
    chain.transport = chain.transport.at(tin);
    let mut auto = auto;
    if let Some(a) = auto.as_deref_mut() {
        a.rack.apply_wide(chain, tin);
        for (p, last) in a.plug.iter().zip(plug_last) {
            let Some(si) = p.slot.filter(|_| !p.live) else {
                continue;
            };
            let Some(v) = af2_core::automation::value_at(&p.points, tin) else {
                continue;
            };
            let v = v.clamp(0.0, 1.0);
            if last.is_nan() || (v - *last).abs() > 1e-7 {
                *last = v;
                chain.set_plugin_param(si, p.id, v);
            }
        }
    }
    let in_gain = if chain.bypass { 1.0 } else { chain.input };
    peak_into(&meter.input, bed, bed, in_gain);
    let mut fx = auto.filter(|a| a.plays_fx());
    let step = if fx.is_some() { FX_STEP } else { n.max(1) };
    let mut a = 0;
    while a < n {
        let b = (a + step).min(n);
        if let Some(au) = fx.as_deref_mut() {
            let at = tin + dt * a as f64;
            au.rack.apply_wide(chain, at);
            apply_fx_lanes_to(&mut au.fx, at, |slot, v| chain.set(slot, v));
        }
        chain.process_keyed(&mut bed[a * ch..b * ch], |slot| {
            let tap = taps.get(slot)?.as_ref()?;
            Some((&tap.l[a..b], &tap.r[a..b]))
        });
        a = b;
    }
    peak_into(&meter.output, bed, bed, 1.0);
}

/// The track's own 3D work for a block (on the engine's threads): its
/// multichannel clips onto its bed and through its effects, or a 3D
/// Bus's effects on its bed.
pub fn render_track(
    t: &mut MixTrack,
    tracks: TrackPtr,
    t0: f64,
    dt: f64,
    n: usize,
    lfe: Option<usize>,
    sources: bool,
) {
    let active = t.active();
    let tin = t0 - dt * t.in_t as f64;
    let transport = t.chain.transport;
    let MixTrack {
        sp,
        auto,
        taps,
        meter,
        ..
    } = t;
    let Some(sp) = sp.as_deref_mut() else {
        return;
    };
    if let Some(room) = &mut sp.room {
        let ch = room.chain.channels();
        if active {
            if let Some(lc) = lfe.filter(|_| room.direct) {
                room.lfe_filter.process(&mut room.bed[..n * ch], ch, lc);
                for (f, v) in room.bed.chunks_exact_mut(ch).zip(&room.pass[..n]) {
                    f[lc] += v;
                }
            }
            // (Its stereo chain never runs: the keys are taken in here.)
            for tap in taps.iter_mut().flatten() {
                // A different strip, finished this block, only read.
                let s = unsafe { &*tracks.get(tap.src) };
                tap.fill(s, n);
            }
            room.chain.transport = transport;
            run_wide(
                &mut room.chain,
                &mut room.bed,
                n,
                auto.as_deref_mut(),
                &mut room.plug_last,
                taps,
                meter,
                tin,
                dt,
            );
        }
    }
    if let Some(feed) = &mut sp.feed {
        let ch = feed.chain.channels();
        feed.bed[..n * ch].fill(0.0);
        if !active {
            return;
        }
        if sources {
            for fc in &mut feed.clips {
                feed_clip(fc, t0, dt, n, &mut feed.bed, ch, &mut feed.scratch);
            }
        }
        feed.in_delay.run(&mut feed.bed[..n * ch]);
        feed.chain.transport = transport;
        run_wide(
            &mut feed.chain,
            &mut feed.bed,
            n,
            auto.as_deref_mut(),
            &mut feed.plug_last,
            taps,
            meter,
            tin,
            dt,
        );
        // Held back with everything placed, when the session steers.
        if !feed.hold.is_empty() {
            let frames = feed.hold.len() / ch;
            for f in feed.bed[..n * ch].chunks_exact_mut(ch) {
                let slot = &mut feed.hold[feed.hold_at * ch..(feed.hold_at + 1) * ch];
                for (v, h) in f.iter_mut().zip(slot.iter_mut()) {
                    std::mem::swap(v, h);
                }
                feed.hold_at = (feed.hold_at + 1) % frames;
            }
        }
    }
}

/// Adds one multichannel clip's block to `bed`: read, through its own
/// effects, then each file channel by its speaker gains.
fn feed_clip(
    fc: &mut FeedClip,
    t0: f64,
    dt: f64,
    n: usize,
    bed: &mut [f32],
    ch: usize,
    scratch: &mut [f32],
) {
    let nc = fc.gains.len();
    let (start, end) = (fc.clip.start, fc.clip.start + fc.clip.length);
    let t1 = t0 + dt * n as f64;
    let file = &mut scratch[..n * nc];
    let mut span = (0, n);
    match fc.fx.as_deref_mut() {
        None => {
            if start >= t1 || end <= t0 {
                return;
            }
            file.fill(0.0);
            read_file(&mut fc.clip, t0, dt, n, file, nc);
        }
        Some(fx) => {
            // As `super::clip_through_fx`.
            let lead = dt * fx.lat as f64;
            let ring = super::CLIP_TAILS.load(std::sync::atomic::Ordering::Relaxed);
            let tail = end <= t0
                && ring
                && fx.running
                && fx.rung < super::TAIL_MAX
                && fx.quiet < super::TAIL_HOLD;
            if start >= t1 + lead || (end <= t0 && !tail) {
                fx.running = false;
                fx.quiet = 0.0;
                fx.rung = 0.0;
                return;
            }
            if !fx.running {
                fx.chain.reset();
                fx.running = true;
                for p in &mut fx.plug {
                    p.last = f64::NAN;
                }
            }
            file.fill(0.0);
            read_file(&mut fc.clip, t0 + lead, dt, n, file, nc);
            let local = t0 + lead - start;
            fx.rack.apply_wide(&mut fx.chain, local);
            for p in &mut fx.plug {
                if let (Some(si), Some(v)) = (p.slot, p.next(local)) {
                    fx.chain.set_plugin_param(si, p.id, v);
                }
            }
            let in_gain = if fx.chain.bypass { 1.0 } else { fx.chain.input };
            peak_into(&fx.meter.input, file, file, in_gain);
            let step = if fx.lanes.is_empty() && fx.rack.is_empty() {
                n.max(1)
            } else {
                FX_STEP
            };
            let mut a = 0;
            while a < n {
                let b = (a + step).min(n);
                let at = local + dt * a as f64;
                fx.rack.apply_wide(&mut fx.chain, at);
                let chain = &mut fx.chain;
                apply_fx_lanes_to(&mut fx.lanes, at, |slot, v| chain.set(slot, v));
                chain.process(&mut file[a * nc..b * nc]);
                a = b;
            }
            peak_into(&fx.meter.output, file, file, 1.0);
            if start > t0 {
                span.0 = (((start - t0) / dt).ceil() as usize).min(n);
            }
            if !ring {
                span.1 = (((end - t0) / dt).ceil().max(0.0) as usize).min(n);
            }
            if ring && t1 > end {
                let past = (t1 - end.max(t0)).max(0.0);
                let peak = file.iter().fold(0f32, |m, v| m.max(v.abs()));
                fx.rung += past;
                fx.quiet = if peak < super::TAIL_FLOOR {
                    fx.quiet + past
                } else {
                    0.0
                };
            }
        }
    }
    if let Some(l) = fc.lfe.as_deref_mut() {
        for &k in &l.1 {
            l.0.process(file, nc, k);
        }
    }
    let width = ch.min(MAX_SPEAKERS);
    for i in span.0..span.1 {
        let frame = &mut bed[i * ch..(i + 1) * ch];
        for (v, gains) in file[i * nc..(i + 1) * nc].iter().zip(&fc.gains) {
            if *v == 0.0 {
                continue;
            }
            for s in 0..width {
                frame[s] += v * gains[s];
            }
        }
    }
}

/// One clip's channels for the block from `t0`, at its gain, fades, and
/// volume and pan lanes, into `out` (interleaved, `nc` wide, silent). Its
/// pan lane turns down the channels of the far side, as it does a stereo
/// clip's; the center stays.
fn read_file(c: &mut MixClip, t0: f64, dt: f64, n: usize, out: &mut [f32], nc: usize) {
    if let Some(mut s) = c.stream.take() {
        // From disk, a piece at a time (at speed 1, forwards).
        let rate = s.stream().rate as f64;
        let mut a = 0;
        while a < n {
            let b = (a + crate::disk::SCRATCH - 1).min(n);
            let ta = t0 + dt * a as f64;
            // A frame early: a hair of rounding in the position worked out
            // below must not fall before the piece (and play as silence).
            let s0 = ((c.offset + ta - c.start) * rate).floor().max(1.0) as usize - 1;
            let span = ((b - a) as f64 * dt * rate).ceil() as usize + 3;
            let buf = s.fill(s0, span);
            let from = (c.offset - s0 as f64 / rate, 1.0, false);
            read_frames(c, buf, from, ta, dt, b - a, &mut out[a * nc..b * nc], nc);
            a = b;
        }
        c.stream = Some(s);
        return;
    }
    match c.prepared.as_deref().and_then(|p| p.ready()) {
        Some(b) => read_frames(c, b, (0.0, 1.0, false), t0, dt, n, out, nc),
        None => {
            let from = (c.offset, c.speed, c.reversed);
            read_frames(c, &c.buf, from, t0, dt, n, out, nc)
        }
    }
}

/// [`read_file`] from `buf`: (offset, speed, reversed) as the clip reads it.
#[allow(clippy::too_many_arguments)]
fn read_frames(
    c: &MixClip,
    buf: &af2_core::AudioBuffer,
    (offset, speed, reversed): (f64, f64, bool),
    t0: f64,
    dt: f64,
    n: usize,
    out: &mut [f32],
    nc: usize,
) {
    let rate = buf.rate as f64;
    let first = if c.start > t0 {
        (((c.start - t0) / dt).ceil() as usize).min(n)
    } else {
        0
    };
    let last = (((c.start + c.length - t0) / dt).ceil().max(0.0) as usize).min(n);
    for i in first..last {
        let local = t0 + dt * i as f64 - c.start;
        if local < 0.0 || local >= c.length {
            continue;
        }
        let x = if reversed {
            let end = (c.length * rate).round() - 1.0;
            offset * rate + (end - local * rate) * speed
        } else {
            (offset + local * speed) * rate
        };
        let g = clip_gain(c, local);
        let frame = &mut out[i * nc..(i + 1) * nc];
        for (o, src) in frame.iter_mut().zip(&buf.channels) {
            *o = super::sample_c(src, x) * g;
        }
        if !c.pan.is_empty() {
            let p = af2_core::automation::value_at(&c.pan, local).unwrap_or(0.0);
            let [pl, pr] = balance(p as f32);
            for (o, side) in frame.iter_mut().zip(&c.sides) {
                *o *= match side {
                    -1 => pl,
                    1 => pr,
                    _ => 1.0,
                };
            }
        }
    }
}

/// Which side a speaker (by its name) is on: -1 left, 1 right, 0 neither.
pub(super) fn side_of(name: &str) -> i8 {
    match name {
        "LFE" => 0,
        n if n.starts_with('L') => -1,
        n if n.starts_with('R') => 1,
        _ => 0,
    }
}

/// The sound of a strip's speakers folded to stereo, added to `l` and
/// `r`: what another strip's sidechain hears of it.
pub(super) fn add_fold(t: &MixTrack, n: usize, l: &mut [f32], r: &mut [f32]) {
    let Some(sp) = t.sp.as_deref() else { return };
    let (Some((bed, _)), true) = (sp.wide(), t.active()) else {
        return;
    };
    let fold = &t.fold;
    for (i, f) in bed.chunks_exact(fold.len().max(1)).take(n).enumerate() {
        for (v, g) in f.iter().zip(fold) {
            l[i] += v * g[0];
            r[i] += v * g[1];
        }
    }
}

/// Splits out two different tracks, both writable.
fn two_mut(tracks: &mut [MixTrack], a: usize, b: usize) -> (&mut MixTrack, &mut MixTrack) {
    debug_assert_ne!(a, b);
    if a < b {
        let (x, y) = tracks.split_at_mut(b);
        (&mut x[a], &mut y[0])
    } else {
        let (x, y) = tracks.split_at_mut(a);
        (&mut y[0], &mut x[b])
    }
}

/// Whether track `i` is a 3D Bus.
pub(super) fn is_room(tracks: &[MixTrack], i: usize) -> bool {
    tracks[i].sp.as_ref().is_some_and(|s| s.room.is_some())
}

/// A send from `ti` into a 3D Bus `bus`: `sl`/`sr` (already at the send's
/// level and aligned) placed by the sender's spot (no Spread or
/// Spatialize).
pub(super) fn place_send(
    tracks: &mut [MixTrack],
    space: &super::SpaceMix,
    ti: usize,
    bus: usize,
    sl: &[f32],
    sr: &[f32],
    n: usize,
) {
    let (ch, lfe) = (space.channels, space.lfe_channel);
    let (t, b) = two_mut(tracks, ti, bus);
    let Some(room) = b.sp.as_deref_mut().and_then(|s| s.room.as_mut()) else {
        return;
    };
    if let Some(p) = t.sp.as_deref_mut().and_then(|s| s.place.as_mut()) {
        p.place(sl, sr, n, &mut room.bed, ch, lfe, false, 1.0);
    }
}

/// One route of a strip: its gains (left and right, where the last block
/// left them and where they go), and whether the volume lane applies.
#[derive(Clone, Copy)]
pub(super) struct Route {
    pub cur: [f32; 2],
    pub target: [f32; 2],
    pub lane: bool,
}

/// Sends strip `ti`'s speakers (its multichannel clips, or a 3D Bus's
/// bed) along one route: send `send`, or its output. Onto the speakers
/// of the master or a 3D Bus as they are, or folded into a stereo bus.
/// A send's pan turns down the far side's speakers; the center stays.
/// `av` is the strip's volume lane this block.
pub(super) fn route_wide(
    space: Option<&mut super::SpaceMix>,
    tracks: &mut [MixTrack],
    av: &[f32],
    ti: usize,
    send: Option<usize>,
    n: usize,
    r: Route,
) {
    let Some(space) = space else {
        return;
    };
    if !tracks[ti].sp.as_ref().is_some_and(|s| s.is_wide()) {
        return;
    }
    let dest = match send {
        Some(k) => Some(tracks[ti].sends[k].bus),
        None => tracks[ti].output,
    };
    if dest == Some(ti) {
        return;
    }
    let (ch, lfe) = (space.channels, space.lfe_channel);
    let av = r.lane.then_some(&av[..n]);
    let to_speakers = dest.is_none_or(|b| is_room(tracks, b));
    let k = 1.0 / n.max(1) as f32;
    let (dl, dr) = ((r.target[0] - r.cur[0]) * k, (r.target[1] - r.cur[1]) * k);
    // The gain of each side at frame `i`, as `super::gain_into` has it.
    let gain = |i: usize| {
        let x = (i + 1) as f32;
        let v = av.map_or(1.0, |v| v[i]);
        ((r.cur[0] + dl * x) * v, (r.cur[1] + dr * x) * v)
    };
    let sp = tracks[ti].sp.as_deref_mut().unwrap();
    let mut out = std::mem::take(&mut sp.out);
    let (bed, direct) = sp.wide().unwrap();
    let fold = &space.fold;
    let buf = &mut space.wide;
    if to_speakers {
        for (i, (o, f)) in buf.chunks_exact_mut(ch).zip(bed.chunks_exact(ch)).take(n).enumerate() {
            let (gl, gr) = gain(i);
            // Apart only in a panned send: the center takes the near
            // side's, which a balance leaves alone.
            let gc = if gl.abs() > gr.abs() { gl } else { gr };
            for (s, (o, v)) in o.iter_mut().zip(f).enumerate() {
                let g = match space.sides[s] {
                    -1 => gl,
                    1 => gr,
                    _ => gc,
                };
                *o = v * g;
            }
        }
    } else {
        for (i, (o, f)) in buf.chunks_exact_mut(2).zip(bed.chunks_exact(ch)).take(n).enumerate() {
            let (gl, gr) = gain(i);
            let (mut l, mut r) = (0.0, 0.0);
            for (v, f) in f.iter().zip(fold) {
                l += v * f[0];
                r += v * f[1];
            }
            o[0] = l * gl;
            o[1] = r * gr;
        }
    }
    let width = if to_speakers { ch } else { 2 };
    let buf = &mut buf[..n * width];
    match send {
        Some(k) => {
            if let Some(d) = out.sends.get_mut(k) {
                d.run(buf);
            }
        }
        None => out.main.run(buf),
    }
    tracks[ti].sp.as_deref_mut().unwrap().out = out;
    let (bed, pass): (&mut [f32], &mut [f32]) = match dest {
        None => (&mut space.bed, &mut space.pass),
        Some(b) => {
            let bus = &mut tracks[b];
            if !to_speakers {
                for (i, f) in buf.chunks_exact(2).enumerate() {
                    bus.l[i] += f[0];
                    bus.r[i] += f[1];
                }
                return;
            }
            let room = bus.sp.as_deref_mut().and_then(|s| s.room.as_mut()).unwrap();
            (&mut room.bed, &mut room.pass)
        }
    };
    for (i, (o, f)) in bed.chunks_exact_mut(ch).zip(buf.chunks_exact(ch)).enumerate() {
        for (s, (o, v)) in o.iter_mut().zip(f).enumerate() {
            if direct && Some(s) == lfe {
                pass[i] += v;
            } else {
                *o += v;
            }
        }
    }
}

impl Mix {
    /// Where track `ti`'s main output goes: Some(bus) or None (master).
    fn dest(&self, ti: usize) -> Option<usize> {
        let t = &self.tracks[ti];
        // Outputs that would close a loop were dropped when it was built.
        t.output.filter(|&bus| bus != ti)
    }

    fn is_room(&self, i: usize) -> bool {
        self.tracks[i].sp.as_ref().is_some_and(|s| s.room.is_some())
    }

    /// Places track `ti`'s stereo sound (`sl`/`sr`, already faded and
    /// aligned) in the room (3D sessions). Returns false when it still has
    /// to go to a stereo bus, as in a stereo session.
    pub(super) fn route_space(&mut self, ti: usize, n: usize) -> bool {
        if self.space.is_none() {
            return false;
        }
        let dest = self.dest(ti);
        let room_dest = dest.filter(|&b| self.is_room(b));
        let Mix {
            space,
            tracks,
            sl,
            sr,
            ..
        } = self;
        let space = space.as_mut().unwrap();
        let ch = space.channels;
        let lfe = space.lfe_channel;
        // A 3D Bus has only its speakers (see `route_wide`).
        if is_room(tracks, ti) {
            return true;
        }
        match (dest, room_dest) {
            // A stereo bus: as in a stereo session.
            (Some(_), None) => false,
            (_, Some(b)) => {
                let (t, bus) = two_mut(tracks, ti, b);
                let room = bus.sp.as_deref_mut().unwrap().room.as_mut().unwrap();
                if let Some(p) = t.sp.as_deref_mut().and_then(|s| s.place.as_mut()) {
                    p.place(sl, sr, n, &mut room.bed, ch, lfe, true, 1.0);
                }
                true
            }
            (None, None) => {
                let sp = &mut tracks[ti].sp;
                if let Some(p) = sp.as_deref_mut().and_then(|s| s.place.as_mut()) {
                    p.place(sl, sr, n, &mut space.bed, ch, lfe, true, 1.0);
                }
                true
            }
        }
    }

    /// Before a block: clears the 3D Buses' beds and moves automated spots.
    pub(super) fn space_begin(&mut self, t_mid: f64, n: usize) {
        let Some(space) = self.space.as_ref() else {
            return;
        };
        let ch = space.channels;
        for t in &mut self.tracks {
            if let Some(sp) = t.sp.as_deref_mut() {
                if let Some(room) = &mut sp.room {
                    room.bed[..n * ch].fill(0.0);
                    room.pass[..n].fill(0.0);
                }
                if let Some(p) = &mut sp.place {
                    p.automate(t_mid);
                }
            }
        }
    }

    /// After a track's outputs: this block's gains are where the next
    /// block glides from.
    pub(super) fn space_end_track(&mut self, ti: usize) {
        if let Some(p) = self.tracks[ti]
            .sp
            .as_deref_mut()
            .and_then(|s| s.place.as_mut())
        {
            p.prev = p.target;
            if let Some(h) = &mut p.hold {
                h.ready = false;
            }
        }
    }

    /// Frames every placed sound is held back by (Place Elements), and
    /// sources are read ahead by so it all still lines up with the clock.
    pub fn lead(&self) -> usize {
        self.lead + self.steer_lead
    }

    /// After a jump: the held-back frame is filled with the sound just
    /// before it (rendered and thrown away), so nothing goes missing.
    pub(super) fn space_prime(&mut self, t0: f64, dt: f64) {
        if self.steer_lead == 0 || self.primed {
            return;
        }
        self.primed = true;
        let mut buf = std::mem::take(&mut self.prime_out);
        let mut left = self.steer_lead;
        let mut t = t0 - self.steer_lead as f64 * dt;
        while left > 0 {
            let n = left.min(BLOCK);
            self.render(t, dt, n, &mut buf, true);
            t += n as f64 * dt;
            left -= n;
        }
        self.prime_out = buf;
        if let Some(sp) = &mut self.space {
            sp.peaks = [0.0; MAX_SPEAKERS];
        }
    }

    /// After every track: the LFE band filter, then the master chain on
    /// the bed, then the per-speaker meters.
    pub(super) fn space_master(&mut self, n: usize) {
        let master = self.master;
        let Some(sp) = self.space.as_mut() else {
            return;
        };
        let ch = sp.channels;
        if let Some(lc) = sp.lfe_channel {
            sp.lfe_filter.process(&mut sp.bed[..n * ch], ch, lc);
            for (f, v) in sp.bed.chunks_exact_mut(ch).zip(&sp.pass[..n]) {
                f[lc] += v;
            }
        }
        sp.chain.process(&mut sp.bed[..n * ch]);
        for f in sp.bed[..n * ch].chunks_exact(ch) {
            for (p, v) in sp.peaks.iter_mut().zip(f) {
                *p = p.max((v * master).abs());
            }
        }
    }

    /// Writes the last block's bed to `out` (after the master fader), in
    /// the export's channel order. Returns the peak (on both sides).
    pub(super) fn write_bed(&mut self, n: usize, out: &mut [f32], t0: f64, dt: f64) -> (f32, f32) {
        let Some(sp) = self.space.as_ref() else {
            return (0.0, 0.0);
        };
        let ch = sp.channels;
        let mut peak = 0.0f32;
        for (i, (o, f)) in out[..n * ch]
            .chunks_exact_mut(ch)
            .zip(sp.bed[..n * ch].chunks_exact(ch))
            .enumerate()
        {
            // The master fader, ramped (or its volume lane).
            let master = self.master_gain(i, n, t0, dt);
            for (k, v) in o.iter_mut().enumerate() {
                let from = sp.bed_order.as_ref().map_or(k, |ord| ord[k]);
                *v = f[from] * master;
                peak = peak.max(v.abs());
            }
        }
        (peak, peak)
    }

    /// Sets the export's channel order: output channel `k` takes bed
    /// channel `order[k]`. Ignored unless it is a reordering of the bed.
    pub fn set_bed_order(&mut self, order: Option<Vec<usize>>) {
        if let Some(sp) = &mut self.space {
            let ok = order.as_ref().is_none_or(|o| {
                let mut s = o.clone();
                s.sort_unstable();
                s == (0..sp.channels).collect::<Vec<_>>()
            });
            if ok {
                sp.bed_order = order;
            }
        }
    }

    /// A new spot for a track (live).
    pub fn set_space(&mut self, track: usize, pos: SpacePos) {
        if let Some(p) = self
            .tracks
            .get_mut(track)
            .and_then(|t| t.sp.as_deref_mut())
            .and_then(|s| s.place.as_mut())
        {
            p.set_pos(pos);
        }
    }

    /// Clears the 3D state after a jump.
    pub(super) fn space_reset(&mut self) {
        for t in &mut self.tracks {
            if let Some(sp) = t.sp.as_deref_mut() {
                if let Some(p) = &mut sp.place {
                    p.reset();
                }
                if let Some(r) = &mut sp.room {
                    r.chain.reset();
                    r.lfe_filter.reset();
                    r.plug_last.fill(f64::NAN);
                }
                if let Some(f) = &mut sp.feed {
                    f.chain.reset();
                    f.in_delay.clear();
                    f.plug_last.fill(f64::NAN);
                    for c in &mut f.clips {
                        if let Some(fx) = c.fx.as_deref_mut() {
                            fx.chain.reset();
                            fx.running = false;
                        }
                        if let Some(l) = c.lfe.as_deref_mut() {
                            l.0.reset();
                        }
                    }
                }
                sp.out.main.clear();
                sp.out.sends.iter_mut().for_each(WideDelay::clear);
            }
        }
        if let Some(sp) = &mut self.space {
            sp.lfe_filter.reset();
        }
        for t in &mut self.tracks {
            if let Some(f) = t.sp.as_deref_mut().and_then(|s| s.feed.as_mut()) {
                f.hold.fill(0.0);
            }
        }
        self.primed = false;
    }

    /// Each speaker's peak since the last call (after the master chain,
    /// with the master fader), in layout order; empty outside 3D.
    pub fn take_bed_peaks(&mut self, out: &mut [f32; MAX_SPEAKERS]) -> usize {
        match &mut self.space {
            Some(sp) => {
                for (o, p) in out.iter_mut().zip(sp.peaks.iter_mut()) {
                    *o = o.max(*p);
                    *p = 0.0;
                }
                sp.channels
            }
            None => 0,
        }
    }

    /// Whether playback puts each speaker on its own device output, given
    /// a device with `outputs` channels (enough for every speaker).
    pub fn speakers_out(&self, outputs: usize) -> bool {
        self.space
            .as_ref()
            .is_some_and(|s| s.speakers && outputs >= s.channels)
    }

    /// Frame `i` of the last block's bed, after the master fader.
    pub fn bed_frame(&self, i: usize, out: &mut [f32]) {
        if let Some(sp) = &self.space {
            let ch = sp.channels;
            for (o, v) in out.iter_mut().zip(&sp.bed[i * ch..(i + 1) * ch]) {
                *o = v * self.master;
            }
        }
    }

    /// Offline: the effects on speakers as [`Mix::set_offline`] does the
    /// stereo ones. Allocates.
    pub(super) fn space_offline(&mut self) {
        for sp in self.tracks.iter_mut().filter_map(|t| t.sp.as_deref_mut()) {
            if let Some(r) = &mut sp.room {
                r.chain.set_offline(true);
            }
            if let Some(f) = &mut sp.feed {
                f.chain.set_offline(true);
                for c in &mut f.clips {
                    if let Some(s) = c.clip.stream.as_deref_mut() {
                        s.blocking = true;
                    }
                    if let Some(fx) = c.fx.as_deref_mut() {
                        fx.chain.set_offline(true);
                        fx.lat = fx.chain.latency();
                    }
                }
            }
        }
        if let Some(sp) = &mut self.space {
            sp.chain.set_offline(true);
        }
    }

    /// The rack of the multichannel clip `id`, if it has one.
    pub fn wide_clip_fx(&mut self, id: af2_core::ClipId) -> Option<&mut WideClipFx> {
        self.tracks
            .iter_mut()
            .filter_map(|t| t.sp.as_deref_mut()?.feed.as_mut())
            .flat_map(|f| f.clips.iter_mut())
            .find(|c| c.clip.id == id)
            .and_then(|c| c.fx.as_deref_mut())
    }

    /// Live effect settings for a track: its multichannel clips' and 3D
    /// Bus's chains get them too.
    pub fn space_param(&mut self, track: usize, slot: usize, vals: &[f32]) {
        if let Some(sp) = self.tracks.get_mut(track).and_then(|t| t.sp.as_deref_mut()) {
            if let Some(r) = &mut sp.room {
                r.chain.set(slot, vals);
            }
            if let Some(f) = &mut sp.feed {
                f.chain.set(slot, vals);
            }
        }
    }

    pub fn space_bypass(&mut self, track: usize, slot: usize, on: bool) {
        if let Some(sp) = self.tracks.get_mut(track).and_then(|t| t.sp.as_deref_mut()) {
            if let Some(r) = &mut sp.room {
                r.chain.set_bypass(slot, on);
            }
            if let Some(f) = &mut sp.feed {
                f.chain.set_bypass(slot, on);
            }
        }
    }

    pub fn space_rack(&mut self, track: usize, rack: &af2_core::Rack) {
        if let Some(sp) = self.tracks.get_mut(track).and_then(|t| t.sp.as_deref_mut()) {
            if let Some(r) = &mut sp.room {
                r.chain.set_rack(rack);
            }
            if let Some(f) = &mut sp.feed {
                f.chain.set_rack(rack);
            }
        }
    }

    pub fn space_chain_mix(&mut self, track: usize, mix: f32) {
        if let Some(sp) = self.tracks.get_mut(track).and_then(|t| t.sp.as_deref_mut()) {
            if let Some(r) = &mut sp.room {
                r.chain.mix = mix;
            }
            if let Some(f) = &mut sp.feed {
                f.chain.mix = mix;
            }
        }
    }
}
