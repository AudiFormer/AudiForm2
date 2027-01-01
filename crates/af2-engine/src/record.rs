// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Recording from input devices and system audio.
//!
//! Sources on one input device share one input stream opened with all of
//! the device's channels; each take picks its own channels from it when
//! recording stops. On ASIO the input is the driver the output already
//! uses (its input and output streams must share one device value).
//!
//! When a device asks for a restart (an ASIO driver's reset request) or
//! fails, the stream is opened again with the same format and the gap is
//! filled with silence so the take stays in time; a device that changed
//! its sample rate ends the take there instead, with a note.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use af2_dsp::live_spectrum::LiveSpectrum;
use af2_core::chan::ChanBuilder;
use af2_core::AudioBuffer;
use af2_dsp::peaks::{PeaksBuilder, BLOCK as PEAK_BLOCK};
use af2_dsp::Peaks;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use crate::capture::{self, RecordSource};
use crate::devices::{self, HostKind};
use crate::health;
use crate::safety;
use crate::{store_max_f32, Ready, Take};

/// Restarts allowed in one take before the device counts as gone.
const MAX_RESTARTS: u32 = 8;

enum Backend {
    Device(#[allow(dead_code)] cpal::Stream),
    Loopback(capture::LoopbackCapture),
    /// Lost, not yet (or no longer) reopened.
    None,
}

/// What each take of a recorder keeps: the index of its source in the
/// list given to [`open_all`], and its channels (None: all of them).
struct Target {
    index: usize,
    source: RecordSource,
    channels: Option<Vec<u16>>,
}

pub(crate) struct Recorder {
    backend: Backend,
    targets: Vec<Target>,
    rx: rtrb::Consumer<f32>,
    /// Samples just taken from the ring (and a frame not whole yet).
    fresh_in: Vec<f32>,
    /// The take, a channel at a time, and its waveform: built as it comes
    /// in, so a long one is ready when it stops.
    chans: Vec<ChanBuilder>,
    peaks: Vec<PeaksBuilder>,
    /// Two channels that have been the same all along.
    twin: bool,
    copy: Option<safety::Writer>,
    /// A copy that stopped early (a full disk).
    copy_ended: Option<safety::SafetyCopy>,
    /// The take so far as min/max pairs, one per [`LIVE_BIN`] frames, for
    /// each channel of each target (drawn behind the playhead while
    /// recording).
    live: Vec<Vec<Vec<[f32; 2]>>>,
    /// The loudest each channel of `live` has been.
    tops: Vec<Vec<f32>>,
    /// Frames already summed into `live`.
    scanned: usize,
    /// The take so far as a coarse spectrogram for each device channel a
    /// target keeps (None: nobody looks at it, as on tracks).
    spectra: Option<Vec<Option<LiveSpectrum>>>,
    pub(crate) rate: u32,
    pub(crate) channels: usize,
    pub(crate) peak: Arc<AtomicU32>,
    /// Sum of squares and sample count of the audio drained since the
    /// meters last asked (interface thread only).
    power: (f64, u64),
    errors: Vec<String>,
    /// Input devices: how to open the stream again after a reset.
    reopen: Option<Reopen>,
    /// Set by the stream's error callback.
    reset: Arc<AtomicBool>,
    heard: Instant,
    restarts: u32,
    /// Waits between restart attempts.
    retry: health::Backoff,
    /// A problem not yet shown to the user.
    fresh: Option<String>,
    /// Input devices: where the stream also hands its buffers to input
    /// monitoring ([`crate::monitor`]), and the device's name.
    pub(crate) tap: Option<crate::monitor::Tap>,
    pub(crate) device_name: String,
}

struct Reopen {
    device: cpal::Device,
    config: cpal::SupportedStreamConfig,
    name: String,
}

/// Frames of silence for a gap of `gap` at `rate` (the time no sound came
/// while the stream restarted).
/// Frames per min/max pair in a recorder's live overview.
pub const LIVE_BIN: usize = 256;

pub fn gap_frames(gap: Duration, rate: u32) -> usize {
    (gap.as_secs_f64() * rate as f64).round() as usize
}

/// A device's input stream, its ring, and its peak. Each buffer is also
/// offered to `tap` for input monitoring.
fn input_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    peak: Arc<AtomicU32>,
    reset: Arc<AtomicBool>,
    tap: crate::monitor::Tap,
) -> Result<(cpal::Stream, rtrb::Consumer<f32>), String> {
    let rate = config.sample_rate().0;
    let channels = (config.channels() as usize).max(1);
    // Ten seconds: the UI drains every frame.
    let (tx, rx) = rtrb::RingBuffer::<f32>::new(rate as usize * channels * 10);
    let cfg: cpal::StreamConfig = config.clone().into();
    macro_rules! go {
        ($t:ty) => {{
            let (mut tx, pk, rs, tp) = (tx, peak.clone(), reset.clone(), tap.clone());
            device.build_input_stream(
                &cfg,
                move |d: &[$t], _| {
                    push_input(d, &mut tx, &pk);
                    crate::monitor::push(&tp, d, channels);
                },
                move |_e: cpal::StreamError| rs.store(true, Ordering::Relaxed),
                None,
            )
        }};
    }
    let stream = match config.sample_format() {
        SampleFormat::F32 => go!(f32),
        SampleFormat::F64 => go!(f64),
        SampleFormat::I16 => go!(i16),
        SampleFormat::I32 => go!(i32),
        SampleFormat::U16 => go!(u16),
        SampleFormat::U32 => go!(u32),
        SampleFormat::I8 => go!(i8),
        SampleFormat::U8 => go!(u8),
        other => return Err(format!("Unsupported input sample format {other:?}.")),
    }
    .map_err(|e| format!("Could not open the recording device: {e}"))?;
    stream
        .play()
        .map_err(|e| format!("Could not start recording: {e}"))?;
    Ok((stream, rx))
}

/// The input callback: convert, push, note the peak. Nothing else.
fn push_input<T: SizedSample>(d: &[T], tx: &mut rtrb::Producer<f32>, peak: &AtomicU32)
where
    f32: FromSample<T>,
{
    let mut m = 0.0f32;
    let mut lost = 0u64;
    for &s in d {
        let v: f32 = s.to_sample();
        m = m.max(v.abs());
        if tx.push(v).is_err() {
            lost += 1;
        }
    }
    store_max_f32(peak, m);
    if lost > 0 {
        crate::health::INPUT_LOST.fetch_add(lost, Ordering::Relaxed);
    }
}

/// Where an input source records from: its device and the channels it
/// takes (None: all).
pub(crate) struct Resolved {
    pub(crate) device: cpal::Device,
    pub(crate) name: String,
    pub(crate) channels: Option<Vec<u16>>,
}

/// The device channels a source's take keeps (0-based, in take order):
/// a mono or stereo pick its own, the plain input and a whole-device pick
/// every channel (None).
pub(crate) fn take_channels(source: &RecordSource) -> Option<Vec<u16>> {
    match source {
        RecordSource::Channels(p) if !p.is_whole() => Some(p.channels.clone()),
        _ => None,
    }
}

pub(crate) fn resolve(
    source: &RecordSource,
    host: HostKind,
    asio: Option<&cpal::Device>,
) -> Result<Resolved, String> {
    let want = match source {
        RecordSource::Channels(p) => p.device.clone(),
        _ => None,
    };
    let channels = take_channels(source);
    if host == HostKind::Asio {
        let dev = asio.ok_or("The ASIO driver is not open.")?;
        let name = dev.name().unwrap_or_else(|_| "ASIO".into());
        if let Some(w) = want.as_deref().filter(|w| *w != name) {
            return Err(format!(
                "\"{w}\" is not the ASIO driver in use ({name}). Pick the driver's inputs on \
                 the track, or switch the driver in Settings > Audio Devices."
            ));
        }
        return Ok(Resolved {
            device: dev.clone(),
            name,
            channels,
        });
    }
    let h = cpal::default_host();
    let device = match want {
        Some(w) => h
            .input_devices()
            .ok()
            .and_then(|mut it| it.find(|d| d.name().is_ok_and(|n| n == w)))
            .ok_or_else(|| format!("The recording device \"{w}\" is not connected."))?,
        None => crate::find_input(&h).ok_or("No recording device was found.")?,
    };
    let name = device.name().unwrap_or_else(|_| "Input".into());
    Ok(Resolved {
        device,
        name,
        channels,
    })
}

impl Recorder {
    fn loopback(index: usize, source: &RecordSource) -> Result<Recorder, String> {
        // Ten seconds of 192 kHz stereo: the UI drains every frame.
        let (tx, rx) = rtrb::RingBuffer::<f32>::new(192_000 * 2 * 10);
        let peak = Arc::new(AtomicU32::new(0));
        let cap = capture::LoopbackCapture::open(source, tx, peak.clone())?;
        let rate = cap.rate;
        Ok(Recorder {
            rate,
            channels: 2,
            backend: Backend::Loopback(cap),
            targets: vec![Target {
                index,
                source: source.clone(),
                channels: None,
            }],
            rx,
            fresh_in: Vec::new(),
            chans: Vec::new(),
            peaks: Vec::new(),
            twin: true,
            copy: safety::Writer::start(rate, 2),
            copy_ended: None,
            live: Vec::new(),
            tops: Vec::new(),
            scanned: 0,
            spectra: None,
            peak,
            power: (0.0, 0),
            errors: Vec::new(),
            reopen: None,
            reset: Arc::new(AtomicBool::new(false)),
            heard: Instant::now(),
            restarts: 0,
            retry: health::Backoff::default(),
            fresh: None,
            tap: None,
            device_name: String::new(),
        })
    }

    fn input(device: cpal::Device, name: String, targets: Vec<Target>) -> Result<Recorder, String> {
        let config = device
            .default_input_config()
            .map_err(|e| format!("The recording device gave no format: {e}"))?;
        let config = cpal::SupportedStreamConfig::new(
            config.channels(),
            cpal::SampleRate(devices::sane_rate(config.sample_rate().0)),
            *config.buffer_size(),
            config.sample_format(),
        );
        let peak = Arc::new(AtomicU32::new(0));
        let reset = Arc::new(AtomicBool::new(false));
        let tap = crate::monitor::new_tap();
        let (stream, rx) =
            input_stream(&device, &config, peak.clone(), reset.clone(), tap.clone())?;
        let (rate, channels) = (config.sample_rate().0, (config.channels() as usize).max(1));
        health::log(&format!(
            "record: \"{name}\", {} Hz, {} channels, {:?}",
            config.sample_rate().0,
            config.channels(),
            config.sample_format()
        ));
        Ok(Recorder {
            backend: Backend::Device(stream),
            targets,
            rx,
            fresh_in: Vec::new(),
            chans: Vec::new(),
            peaks: Vec::new(),
            twin: true,
            copy: safety::Writer::start(rate, channels),
            copy_ended: None,
            live: Vec::new(),
            tops: Vec::new(),
            scanned: 0,
            spectra: None,
            rate,
            channels,
            peak,
            power: (0.0, 0),
            errors: Vec::new(),
            reopen: Some(Reopen {
                device,
                config,
                name: name.clone(),
            }),
            reset,
            heard: Instant::now(),
            restarts: 0,
            retry: health::Backoff::default(),
            fresh: None,
            tap: Some(tap),
            device_name: name,
        })
    }

    /// Moves what arrived into the take, and restarts an input that asked
    /// for it. Call every frame.
    pub(crate) fn drain(&mut self) {
        let mut got = false;
        while let Ok(s) = self.rx.pop() {
            self.fresh_in.push(s);
            self.power.0 += (s as f64) * (s as f64);
            self.power.1 += 1;
            got = true;
        }
        if got {
            self.heard = Instant::now();
        }
        self.take_in();
        if self.copy.as_ref().is_some_and(safety::Writer::failed) {
            // What it holds so far stays until the take is saved.
            self.fresh = Some(
                "The recording goes on, but its safety copy on disk stopped (is the disk full?)."
                    .into(),
            );
            self.copy_ended = self.copy.take().map(safety::Writer::finish);
        }
        if self.reset.load(Ordering::Relaxed) && self.retry.due(Instant::now()) {
            self.reset.store(false, Ordering::Relaxed);
            self.restart();
        }
    }

    /// The mean square of the audio drained since the last call.
    pub(crate) fn take_mean_square(&mut self) -> Option<f32> {
        let (sum, n) = std::mem::take(&mut self.power);
        (n > 0).then(|| (sum / n as f64) as f32)
    }

    fn restart(&mut self) {
        let Some(re) = self.reopen.take() else {
            return;
        };
        // Let go of the old stream before asking for a new one.
        self.backend = Backend::None;
        while let Ok(s) = self.rx.pop() {
            self.fresh_in.push(s);
        }
        self.restarts += 1;
        if self.restarts > MAX_RESTARTS {
            self.errors.push(format!(
                "{} kept failing, so the take stopped there.",
                re.name
            ));
            self.fresh = self.errors.last().cloned();
            return;
        }
        let now_rate = re
            .device
            .default_input_config()
            .ok()
            .map(|c| devices::sane_rate(c.sample_rate().0));
        if let Some(r) = now_rate.filter(|&r| r != self.rate) {
            self.errors.push(format!(
                "The audio driver switched from {} Hz to {r} Hz while recording, so the take \
                 stopped there.",
                self.rate
            ));
            self.fresh = self.errors.last().cloned();
            return;
        }
        let tap = self.tap.clone().unwrap_or_else(crate::monitor::new_tap);
        match input_stream(
            &re.device,
            &re.config,
            self.peak.clone(),
            self.reset.clone(),
            tap,
        ) {
            Ok((stream, rx)) => {
                // Silence for the time no sound came, so the take stays in time.
                let gap = gap_frames(self.heard.elapsed(), self.rate) * self.channels;
                let part = self.fresh_in.len() % self.channels;
                let whole = if part > 0 { self.channels - part } else { 0 };
                self.fresh_in.resize(self.fresh_in.len() + whole + gap, 0.0);
                self.heard = Instant::now();
                self.rx = rx;
                self.backend = Backend::Device(stream);
                self.retry.reset();
                health::log(&format!(
                    "record: \"{}\" asked for a restart; the input started again",
                    re.name
                ));
                self.reopen = Some(re);
            }
            Err(e) => {
                health::log(&format!("record: restart failed: {e}"));
                self.errors
                    .push(format!("The recording device went away: {e}"));
                self.fresh = self.errors.last().cloned();
                // Try again after a wait.
                self.reset.store(true, Ordering::Relaxed);
                self.reopen = Some(re);
            }
        }
    }

    /// Splits what came in into the take's channels (whole frames; the
    /// rest waits) and brings the live overview up to date.
    fn take_in(&mut self) {
        let ch = self.channels.max(1);
        self.chans.resize_with(ch, Default::default);
        self.peaks.resize_with(ch, Default::default);
        let n = self.fresh_in.len() / ch * ch;
        if n > 0 {
            let data = &self.fresh_in[..n];
            if ch == 2 && self.twin {
                self.twin = data.chunks_exact(2).all(|f| (f[0] - f[1]).abs() <= 1e-6);
            }
            let mut one = Vec::with_capacity(n / ch);
            for (c, (out, pk)) in self.chans.iter_mut().zip(&mut self.peaks).enumerate() {
                one.clear();
                one.extend(data.iter().skip(c).step_by(ch));
                out.push(&one);
                pk.push(&one);
                if let Some(Some(s)) = self.spectra.as_mut().and_then(|s| s.get_mut(c)) {
                    s.push(&one);
                }
            }
            if let Some(w) = &self.copy {
                w.push(data);
            }
            self.fresh_in.drain(..n);
        }
        self.scan();
    }

    /// Keeps a coarse spectrogram of the take from here on.
    pub(crate) fn watch_spectrum(&mut self) {
        let kept = |c: usize| {
            self.targets.iter().any(|t| t.channels.as_ref().is_none_or(|k| k.iter().any(|&k| usize::from(k) == c)))
        };
        let of = |c| kept(c).then(|| LiveSpectrum::new(self.rate));
        self.spectra = Some((0..self.channels.max(1)).map(of).collect());
    }

    /// Each target's index and the spectrograms of its channels, those
    /// [`Recorder::live`] shows.
    pub(crate) fn spectra(&self) -> impl Iterator<Item = (usize, Vec<&LiveSpectrum>)> {
        self.targets.iter().enumerate().filter_map(|(k, t)| {
            let all = self.spectra.as_ref()?;
            let chans = target_channels(t.channels.as_deref(), all.len());
            let one = self.tops.get(k).and_then(|tops| self.one_side(t, tops));
            let shown = one.map_or(chans.as_slice(), |k| &chans[k..=k]);
            Some((t.index, shown.iter().filter_map(|&c| all.get(c)?.as_ref()).collect()))
        })
    }

    /// The one channel shown of a plain input with a mic in one side.
    fn one_side(&self, t: &Target, tops: &[f32]) -> Option<usize> {
        match (&t.source, tops) {
            (RecordSource::Input, &[a, b]) if t.channels.is_none() => {
                if self.twin || b < SILENT_PEAK {
                    Some(0)
                } else {
                    (a < SILENT_PEAK).then_some(1)
                }
            }
            _ => None,
        }
    }

    fn frames(&self) -> usize {
        self.chans.first().map_or(0, ChanBuilder::frames)
    }

    /// Sums the frames that came in since the last call into `live`
    /// (whole bins only; the rest waits for more).
    fn scan(&mut self) {
        if self.live.len() != self.targets.len() {
            self.live = vec![Vec::new(); self.targets.len()];
            self.tops = vec![Vec::new(); self.targets.len()];
        }
        while self.scanned + LIVE_BIN <= self.frames() {
            let b = self.scanned / LIVE_BIN;
            for ((t, out), tops) in self.targets.iter().zip(&mut self.live).zip(&mut self.tops) {
                let chans = target_channels(t.channels.as_deref(), self.peaks.len());
                out.resize_with(chans.len(), Vec::new);
                tops.resize(chans.len(), 0.0);
                for ((c, out), top) in chans.into_iter().zip(out).zip(tops) {
                    let v = bin(&self.peaks, b, c);
                    *top = top.max(v[1]).max(-v[0]);
                    out.push(v);
                }
            }
            self.scanned += LIVE_BIN;
        }
    }

    /// The device this input recorder records from (None: system audio).
    pub(crate) fn device(&self) -> Option<&str> {
        self.reopen.as_ref().map(|r| r.name.as_str())
    }

    /// Takes one more source from this input's stream, from the start of
    /// the take (the stream already holds every channel of the device).
    pub(crate) fn add_target(&mut self, index: usize, source: RecordSource, channels: Option<Vec<u16>>) {
        let live: Vec<Vec<_>> = target_channels(channels.as_deref(), self.peaks.len())
            .into_iter()
            .map(|c| (0..self.scanned / LIVE_BIN).map(|b| bin(&self.peaks, b, c)).collect())
            .collect();
        let top = |v: &Vec<[f32; 2]>| v.iter().fold(0.0f32, |t, b| t.max(b[1]).max(-b[0]));
        let tops = live.iter().map(top).collect();
        self.scan();
        self.targets.push(Target { index, source, channels });
        self.live.push(live);
        self.tops.push(tops);
    }

    /// Silence for the first `secs` of the take: a source opened after
    /// recording began lines up with the others.
    pub(crate) fn lead_in(&mut self, secs: f64) {
        let frames = (secs.max(0.0) * self.rate as f64).round() as usize;
        self.take_in();
        // What it already took in moves behind the silence.
        let had = self.frames();
        let old: Vec<_> = std::mem::take(&mut self.chans)
            .into_iter()
            .map(ChanBuilder::finish)
            .collect();
        self.peaks.clear();
        self.live.clear();
        self.tops.clear();
        self.scanned = 0;
        if self.spectra.is_some() {
            self.watch_spectrum();
        }
        if had > 0 && self.copy.take().map(safety::Writer::finish).is_some() {
            self.copy = safety::Writer::start(self.rate, self.channels);
        }
        let mut data = vec![0.0; frames * self.channels.max(1)];
        data.extend((0..had).flat_map(|f| old.iter().map(move |c| c.at(f).unwrap_or(0.0))));
        data.append(&mut self.fresh_in);
        self.fresh_in = data;
        self.take_in();
    }

    /// The sources this recorder records, by index.
    pub(crate) fn indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.targets.iter().map(|t| t.index)
    }

    /// The take so far for each target: (source index, min/max per
    /// [`LIVE_BIN`] frames).
    /// Each target's index and its channels so far. The plain input with a
    /// mic in one side of a stereo device is kept mono, so it shows as one.
    pub(crate) fn live(&self) -> impl Iterator<Item = (usize, &[Vec<[f32; 2]>])> {
        self.targets.iter().zip(&self.live).zip(&self.tops).map(|((t, l), tops)| {
            let one = self.one_side(t, tops);
            (t.index, one.map_or(l.as_slice(), |k| &l[k..=k]))
        })
    }

    pub(crate) fn len_secs(&self) -> f64 {
        self.frames() as f64 / self.rate.max(1) as f64
    }

    pub(crate) fn take_error(&mut self) -> Option<String> {
        match &self.backend {
            Backend::Loopback(c) => c.take_error().inspect(|e| self.errors.push(e.clone())),
            _ => self.fresh.take(),
        }
    }

    fn finish(mut self) -> Vec<(usize, Take)> {
        let mut note = None;
        if let Backend::Loopback(c) = &mut self.backend {
            c.stop();
            note = c.note.clone();
        }
        if let Backend::Loopback(c) = &self.backend {
            if let Some(e) = c.take_error() {
                self.errors.push(e);
            }
        }
        self.backend = Backend::None;
        while let Ok(s) = self.rx.pop() {
            self.fresh_in.push(s);
        }
        if let Some(e) = self.errors.last() {
            note = Some(e.clone());
        }
        self.take_in();
        let (rate, frames) = (self.rate, self.frames());
        let twin = self.twin && self.channels == 2 && frames > 0;
        let copy = self
            .copy
            .take()
            .map(safety::Writer::finish)
            .or(self.copy_ended.take())
            .map(Arc::new);
        let chans: Vec<af2_core::Chan> = std::mem::take(&mut self.chans)
            .into_iter()
            .map(ChanBuilder::finish)
            .collect();
        let peaks: Vec<Peaks> = std::mem::take(&mut self.peaks)
            .into_iter()
            .map(PeaksBuilder::finish)
            .collect();
        // A channel the device doesn't have records silence.
        let silent = || {
            let (mut c, mut p) = (ChanBuilder::default(), PeaksBuilder::default());
            let z = [0.0; 4096];
            let mut left = frames;
            while left > 0 {
                let n = left.min(z.len());
                c.push(&z[..n]);
                p.push(&z[..n]);
                left -= n;
            }
            (c.finish(), p.finish())
        };
        self.targets
            .into_iter()
            .map(|t| {
                let (channels, peaks): (Vec<_>, Vec<_>) = match &t.channels {
                    None => (chans.clone(), peaks.clone()),
                    Some(c) => c
                        .iter()
                        .map(|&c| match chans.get(usize::from(c)) {
                            Some(x) => (x.clone(), peaks[usize::from(c)].clone()),
                            None => silent(),
                        })
                        .unzip(),
                };
                let ready = Ready {
                    peaks: Peaks::join(&peaks),
                    twin: twin && t.channels.is_none(),
                };
                let buf = AudioBuffer { rate, channels };
                (
                    t.index,
                    Take {
                        source: t.source,
                        buf,
                        note: note.clone(),
                        ready: Some(ready),
                        copy: copy.clone(),
                    },
                )
            })
            .collect()
    }
}

/// An input opened only to be heard (not recorded): its buffers go
/// straight to the monitor's tap.
pub(crate) struct MonitorStream {
    _stream: cpal::Stream,
    pub(crate) name: String,
    pub(crate) tap: crate::monitor::Tap,
    pub(crate) rate: u32,
    pub(crate) channels: usize,
    /// Set by the stream's error callback (a driver reset or a device gone).
    pub(crate) reset: Arc<AtomicBool>,
}

/// Opens `device` for monitoring at `rate` (the output's), in the format
/// the recorder would use when that runs at `rate`.
pub(crate) fn monitor_stream(
    device: &cpal::Device,
    name: &str,
    rate: u32,
) -> Result<MonitorStream, String> {
    let def = device
        .default_input_config()
        .map_err(|e| format!("{name} gave no input format: {e}"))?;
    let config = if devices::sane_rate(def.sample_rate().0) == rate {
        cpal::SupportedStreamConfig::new(
            def.channels(),
            cpal::SampleRate(rate),
            *def.buffer_size(),
            def.sample_format(),
        )
    } else {
        device
            .supported_input_configs()
            .ok()
            .and_then(|mut it| {
                it.find(|c| {
                    c.channels() == def.channels()
                        && c.min_sample_rate().0 <= rate
                        && rate <= c.max_sample_rate().0
                })
            })
            .map(|c| c.with_sample_rate(cpal::SampleRate(rate)))
            .ok_or_else(|| {
                format!(
                    "{name} runs at {} Hz and the output at {rate} Hz, so it can't be heard live.",
                    def.sample_rate().0
                )
            })?
    };
    let channels = (config.channels() as usize).max(1);
    let cfg: cpal::StreamConfig = config.clone().into();
    let tap = crate::monitor::new_tap();
    let reset = Arc::new(AtomicBool::new(false));
    macro_rules! go {
        ($t:ty) => {{
            let (tp, rs) = (tap.clone(), reset.clone());
            device.build_input_stream(
                &cfg,
                move |d: &[$t], _| crate::monitor::push(&tp, d, channels),
                move |_e: cpal::StreamError| rs.store(true, Ordering::Relaxed),
                None,
            )
        }};
    }
    let stream = match config.sample_format() {
        SampleFormat::F32 => go!(f32),
        SampleFormat::F64 => go!(f64),
        SampleFormat::I16 => go!(i16),
        SampleFormat::I32 => go!(i32),
        SampleFormat::U16 => go!(u16),
        SampleFormat::U32 => go!(u32),
        SampleFormat::I8 => go!(i8),
        SampleFormat::U8 => go!(u8),
        other => return Err(format!("Unsupported input sample format {other:?}.")),
    }
    .map_err(|e| format!("Could not open {name} to hear it live: {e}"))?;
    stream
        .play()
        .map_err(|e| format!("Could not start {name} to hear it live: {e}"))?;
    health::log(&format!(
        "monitor: \"{name}\", {rate} Hz, {channels} channels, {:?}",
        config.sample_format()
    ));
    Ok(MonitorStream {
        _stream: stream,
        name: name.to_string(),
        tap,
        rate,
        channels,
        reset,
    })
}

/// Below this peak a channel counts as silent (-66 dBFS: an unplugged
/// input's hiss, well under any real signal).
pub const SILENT_PEAK: f32 = 0.0005;

/// The device channels a target keeps (None: all `n` of them).
fn target_channels(channels: Option<&[u16]>, n: usize) -> Vec<usize> {
    match channels {
        None => (0..n).collect(),
        Some(cs) => cs.iter().map(|&c| usize::from(c)).collect(),
    }
}

/// Min/max of device channel `c` over live bin `b`, from the takes' peaks
/// (which are finer).
fn bin(peaks: &[PeaksBuilder], b: usize, c: usize) -> [f32; 2] {
    const PER: usize = LIVE_BIN / PEAK_BLOCK;
    let (mut lo, mut hi) = (0.0f32, 0.0f32);
    if let Some(p) = peaks.get(c) {
        for &(l, h) in &p.blocks()[b * PER..(b + 1) * PER] {
            lo = lo.min(l);
            hi = hi.max(h);
        }
    }
    [lo, hi]
}

/// Adds `source` (index `index`) to a running recording: a source on a
/// device already being recorded picks its channels from that stream,
/// from the start of the take; any other opens now, with silence for the
/// `elapsed` seconds before it so it stays in time.
pub(crate) fn add_to(
    recs: &mut Vec<Recorder>,
    index: usize,
    source: &RecordSource,
    elapsed: f64,
    host: HostKind,
    asio: Option<&cpal::Device>,
) -> Result<(), String> {
    if !source.is_system() {
        let r = resolve(source, host, asio)?;
        if let Some(rec) = recs.iter_mut().find(|x| x.device() == Some(r.name.as_str())) {
            rec.add_target(index, source.clone(), r.channels);
            return Ok(());
        }
    }
    let mut opened = open_all(std::slice::from_ref(source), host, asio)?;
    for rec in &mut opened {
        for t in &mut rec.targets {
            t.index = index;
        }
        rec.lead_in(elapsed);
    }
    recs.append(&mut opened);
    Ok(())
}

/// Opens every source: input sources grouped by device (one stream each),
/// system sources one capture each. All or nothing.
pub(crate) fn open_all(
    sources: &[RecordSource],
    host: HostKind,
    asio: Option<&cpal::Device>,
) -> Result<Vec<Recorder>, String> {
    let mut recs = Vec::new();
    let mut groups: Vec<(String, cpal::Device, Vec<Target>)> = Vec::new();
    for (index, s) in sources.iter().enumerate() {
        if s.is_system() {
            recs.push(Recorder::loopback(index, s).map_err(|e| format!("{}: {e}", s.label()))?);
            continue;
        }
        let r = resolve(s, host, asio)?;
        let t = Target {
            index,
            source: s.clone(),
            channels: r.channels,
        };
        match groups.iter_mut().find(|(n, _, _)| *n == r.name) {
            Some((_, _, ts)) => ts.push(t),
            None => groups.push((r.name, r.device, vec![t])),
        }
    }
    for (name, device, targets) in groups {
        recs.push(Recorder::input(device, name, targets)?);
    }
    Ok(recs)
}

/// Stops every recorder and returns the takes in source order.
pub(crate) fn finish_all(recs: Vec<Recorder>) -> Vec<Take> {
    let mut all: Vec<(usize, Take)> = recs.into_iter().flat_map(Recorder::finish).collect();
    all.sort_by_key(|(i, _)| *i);
    all.into_iter().map(|(_, t)| t).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_live_overview_follows_each_targets_channels() {
        let frames = LIVE_BIN * 2 + 10;
        let mut data = Vec::new();
        for f in 0..frames {
            data.push(if f < LIVE_BIN { 0.5 } else { 0.0 });
            data.push(-0.25);
        }
        let targets = vec![
            Target {
                index: 0,
                source: RecordSource::Input,
                channels: Some(vec![0]),
            },
            Target {
                index: 1,
                source: RecordSource::Input,
                channels: Some(vec![1]),
            },
        ];
        let mut r = fake(targets, 2, data);
        r.scan();
        let live: Vec<_> = r.live().map(|(i, l)| (i, l.to_vec())).collect();
        assert_eq!(live[0].1, vec![vec![[0.0, 0.5], [0.0, 0.0]]]);
        assert_eq!(live[1].1, vec![vec![[-0.25, 0.0], [-0.25, 0.0]]]);
        assert_eq!(r.scanned, LIVE_BIN * 2);
    }

    #[test]
    fn a_stereo_take_shows_both_sides_and_one_mic_shows_one() {
        let feed = |l: f32, r: f32| (0..LIVE_BIN).flat_map(|_| [l, r]).collect::<Vec<f32>>();
        let live = |source: RecordSource, channels, data| {
            let mut r = fake(vec![Target { index: 0, source, channels }], 2, data);
            r.scan();
            let v = r.live().next().unwrap().1.to_vec();
            v
        };
        let pair = RecordSource::Channels(crate::routing::InputPick {
            device: Some("SSL".into()),
            channels: vec![0, 1],
        });
        let both = vec![vec![[0.0, 0.5]], vec![[-0.25, 0.0]]];
        assert_eq!(live(pair.clone(), Some(vec![0, 1]), feed(0.5, -0.25)), both);
        assert_eq!(live(RecordSource::Input, None, feed(0.5, -0.25)), both);
        // A pair picked on purpose stays two, whatever is on it.
        assert_eq!(live(pair, Some(vec![0, 1]), feed(0.5, 0.0)).len(), 2);
        // The plain input keeps one signal as mono, so it shows one.
        assert_eq!(live(RecordSource::Input, None, feed(0.5, 0.0)), [[[0.0, 0.5]]]);
        assert_eq!(live(RecordSource::Input, None, feed(0.0, 0.5)), [[[0.0, 0.5]]]);
        assert_eq!(live(RecordSource::Input, None, feed(0.5, 0.5)), [[[0.0, 0.5]]]);
    }

    #[test]
    fn the_live_spectrum_shows_the_channels_the_overview_does() {
        let tone = |i: usize, a: f32| (i as f32 * 0.2).sin() * a;
        let run = |source: RecordSource, channels, a: f32, b: f32| {
            let mut r = fake(vec![Target { index: 0, source, channels }], 2, Vec::new());
            assert_eq!(r.spectra().count(), 0);
            r.watch_spectrum();
            for s in 0..20 {
                r.fresh_in = (0..800).flat_map(|i| [tone(s * 800 + i, a), tone(s * 800 + i, b)]).collect();
                r.take_in();
            }
            let (_, shown) = r.spectra().next().unwrap();
            let top = |s: &&LiveSpectrum| *s.column(3).unwrap().iter().max().unwrap();
            shown.iter().map(top).collect::<Vec<u8>>()
        };
        let both = run(RecordSource::Input, None, 0.5, 0.05);
        assert!(both.len() == 2 && both[0] > both[1] + 30, "{both:?}");
        // A mic in the right side only shows as the one it is kept as.
        let right = run(RecordSource::Input, None, 0.0, 0.5);
        assert!(right.len() == 1 && right[0] > 150, "{right:?}");
        let second = RecordSource::Channels(crate::routing::InputPick { device: Some("SSL".into()), channels: vec![1] });
        assert_eq!(run(second, Some(vec![1]), 0.05, 0.5), right);
    }

    #[test]
    fn a_source_added_mid_take_gets_its_channel_from_the_start_and_one_opened_late_is_padded() {
        use crate::routing::InputPick;
        let mono = |c: u16| {
            RecordSource::Channels(InputPick {
                device: Some("SSL 2+ MKII".into()),
                channels: vec![c],
            })
        };
        // Input 1 records; input 2 of the same device is punched in after
        // two bins: it gets input 2 from the very start, live and taken.
        let frames = LIVE_BIN * 2;
        let data: Vec<f32> = (0..frames).flat_map(|_| [0.5, -0.25]).collect();
        let mut a = fake(
            vec![Target { index: 0, source: mono(0), channels: Some(vec![0]) }],
            2,
            data,
        );
        a.scan();
        a.add_target(1, mono(1), Some(vec![1]));
        a.fresh_in.extend((0..LIVE_BIN).flat_map(|_| [0.0, 0.75]));
        a.take_in();
        let live: Vec<_> = a.live().map(|(i, l)| (i, l.to_vec())).collect();
        assert_eq!(live[1], (1, vec![vec![[-0.25, 0.0], [-0.25, 0.0], [0.0, 0.75]]]));
        assert_eq!(live[0].1[0].len(), 3);
        // Another device opened one bin in: silent before, then its sound.
        let mut b = fake(
            vec![Target { index: 2, source: RecordSource::Input, channels: None }],
            1,
            vec![0.5; LIVE_BIN],
        );
        b.lead_in(LIVE_BIN as f64 / 48_000.0);
        assert_eq!(b.live().next().unwrap().1, &[vec![[0.0, 0.0], [0.0, 0.5]]]);
        let takes = finish_all(vec![b, a]);
        assert_eq!(takes.len(), 3);
        assert_eq!(takes[1].buf.frames(), frames + LIVE_BIN);
        assert_eq!(takes[1].buf.channels[0][0], -0.25);
        assert_eq!(takes[2].buf.channels[0][..LIVE_BIN], vec![0.0; LIVE_BIN][..]);
        assert_eq!(takes[2].buf.channels[0][LIVE_BIN], 0.5);
    }

    #[test]
    fn gaps_are_filled_by_the_clock() {
        assert_eq!(gap_frames(Duration::from_millis(250), 48_000), 12_000);
        assert_eq!(gap_frames(Duration::ZERO, 48_000), 0);
        assert_eq!(gap_frames(Duration::from_secs(2), 44_100), 88_200);
    }

    fn fake(targets: Vec<Target>, channels: usize, data: Vec<f32>) -> Recorder {
        let (_tx, rx) = rtrb::RingBuffer::<f32>::new(4);
        let mut r = Recorder {
            backend: Backend::None,
            targets,
            rx,
            fresh_in: data,
            chans: Vec::new(),
            peaks: Vec::new(),
            twin: true,
            copy: None,
            copy_ended: None,
            live: Vec::new(),
            tops: Vec::new(),
            scanned: 0,
            spectra: None,
            rate: 48_000,
            channels,
            peak: Arc::new(AtomicU32::new(0)),
            power: (0.0, 0),
            errors: Vec::new(),
            reopen: None,
            reset: Arc::new(AtomicBool::new(false)),
            heard: Instant::now(),
            restarts: 0,
            retry: health::Backoff::default(),
            fresh: None,
            tap: None,
            device_name: String::new(),
        };
        r.take_in();
        r
    }

    /// A long take, as fast as it can be fed: stopping must not depend on
    /// how long it ran. `AF2_TAKE_MIN` sets the minutes.
    #[test]
    fn a_long_take_is_ready_as_soon_as_it_stops() {
        let min: usize = std::env::var("AF2_TAKE_MIN").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
        let target = Target { index: 0, source: RecordSource::Input, channels: None };
        let mut r = fake(vec![target], 4, Vec::new());
        // 24-bit sound on two inputs, nothing on the others.
        let block: Vec<f32> = (0..800)
            .flat_map(|i| {
                let v = ((i * 7919) % 100_000) as f32 / 8_388_608.0;
                [v, -v, 0.0, 0.0]
            })
            .collect();
        let n = 48_000 * 60 * min / 800;
        let t = Instant::now();
        for _ in 0..n {
            r.fresh_in.extend_from_slice(&block);
            r.take_in();
        }
        let fed = t.elapsed();
        let t = Instant::now();
        let takes = finish_all(vec![r]);
        let stop = t.elapsed();
        let buf = &takes[0].buf;
        eprintln!(
            "{min} min of 4 channels: fed in {fed:.1?} ({:.1?} a frame), stopped in {stop:.1?}, {} MB",
            fed / n as u32,
            buf.bytes() >> 20
        );
        assert_eq!(buf.frames(), n * 800);
        assert!(stop < Duration::from_millis(500), "{stop:?}");
        assert!(buf.bytes() * 2 < buf.frames() * 16, "held compactly");
        assert_eq!(buf.channels[1].at(801), Some(-block[4]));
        let ready = takes[0].ready.as_ref().unwrap();
        assert!(ready.peaks == Peaks::build(buf), "the waveform is the same as one made after");
    }

    #[test]
    fn a_take_knows_when_both_sides_are_the_same() {
        let t = || vec![Target { index: 0, source: RecordSource::Input, channels: None }];
        let same = finish_all(vec![fake(t(), 2, vec![0.1, 0.1, 0.2, 0.2])]);
        assert!(same[0].ready.as_ref().unwrap().twin);
        let not = finish_all(vec![fake(t(), 2, vec![0.1, 0.1, 0.2, 0.3])]);
        assert!(!not[0].ready.as_ref().unwrap().twin);
    }

    #[test]
    fn tracks_on_one_device_get_their_own_channels_in_source_order() {
        use crate::routing::InputPick;
        let pick = |c: Vec<u16>| {
            RecordSource::Channels(InputPick {
                device: Some("SSL 2+ MKII".into()),
                channels: c,
            })
        };
        // Two channels, three frames; sources 0 and 2 on this device,
        // source 1 elsewhere.
        let a = fake(
            vec![
                Target {
                    index: 2,
                    source: pick(vec![1]),
                    channels: Some(vec![1]),
                },
                Target {
                    index: 0,
                    source: pick(vec![0, 1]),
                    channels: Some(vec![0, 1]),
                },
            ],
            2,
            vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0],
        );
        let b = fake(
            vec![Target {
                index: 1,
                source: RecordSource::Input,
                channels: None,
            }],
            1,
            vec![0.5, 0.5],
        );
        let takes = finish_all(vec![a, b]);
        assert_eq!(takes.len(), 3);
        assert_eq!(
            takes[0].buf.channels,
            vec![vec![1.0, 3.0, 5.0], vec![2.0, 4.0, 6.0]]
        );
        assert_eq!(takes[1].source, RecordSource::Input);
        assert_eq!(takes[1].buf.channels, vec![vec![0.5, 0.5]]);
        assert_eq!(takes[2].buf.channels, vec![vec![2.0, 4.0, 6.0]]);
    }

    #[test]
    fn stereo_pairs_put_their_inputs_left_and_right_and_the_whole_device_keeps_all() {
        use crate::routing::InputPick;
        let dev = Some("SSL ASIO Driver 1".to_string());
        let pair = |a: u16| {
            RecordSource::Channels(InputPick {
                device: dev.clone(),
                channels: vec![a, a + 1],
            })
        };
        let whole = RecordSource::Channels(InputPick::whole(dev.clone()));
        assert_eq!(take_channels(&pair(0)), Some(vec![0, 1]));
        assert_eq!(take_channels(&pair(2)), Some(vec![2, 3]));
        assert_eq!(take_channels(&whole), None);
        assert_eq!(take_channels(&RecordSource::Input), None);
        // Four inputs, two frames: input n plays n (and 10 + n next frame).
        let data = vec![1.0, 2.0, 3.0, 4.0, 11.0, 12.0, 13.0, 14.0];
        let targets = [pair(0), pair(2), whole]
            .into_iter()
            .enumerate()
            .map(|(index, source)| Target {
                index,
                channels: take_channels(&source),
                source,
            })
            .collect();
        let takes = finish_all(vec![fake(targets, 4, data)]);
        assert_eq!(takes[0].buf.channels, vec![vec![1.0, 11.0], vec![2.0, 12.0]]);
        assert_eq!(takes[1].buf.channels, vec![vec![3.0, 13.0], vec![4.0, 14.0]]);
        assert_eq!(takes[2].buf.num_channels(), 4);
        assert_eq!(takes[2].buf.channels[3], vec![4.0, 14.0]);
    }

    #[test]
    fn a_failed_take_keeps_what_it_got_and_says_why() {
        let mut r = fake(
            vec![Target {
                index: 0,
                source: RecordSource::Input,
                channels: None,
            }],
            1,
            vec![0.1; 10],
        );
        r.errors.push("The recording device went away.".into());
        let t = finish_all(vec![r]);
        assert_eq!(t[0].buf.frames(), 10);
        assert_eq!(
            t[0].note.as_deref(),
            Some("The recording device went away.")
        );
    }

    #[test]
    fn asio_inputs_must_be_the_driver_in_use() {
        use crate::routing::InputPick;
        let s = RecordSource::Channels(InputPick {
            device: Some("Other ASIO".into()),
            channels: vec![0],
        });
        // No driver open at all.
        let e = resolve(&s, HostKind::Asio, None).err().unwrap();
        assert_eq!(e, "The ASIO driver is not open.");
    }
}
