// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! A first look at a file without decoding it whole: its length from its
//! header ([`probe_duration`]) and a coarse picture of its sound
//! ([`read_overview`]), for a preview while files are being dragged.

use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CodecParameters, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

fn ext_of(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn open_format(src: Box<dyn MediaSource>, ext: &str) -> Option<Box<dyn FormatReader>> {
    let mss = MediaSourceStream::new(src, Default::default());
    let mut hint = Hint::new();
    if !ext.is_empty() {
        hint.with_extension(ext);
    }
    // Gapless, as files are decoded on opening: the length matches.
    let opts = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    symphonia::default::get_probe()
        .format(&hint, mss, &opts, &MetadataOptions::default())
        .ok()
        .map(|p| p.format)
}

/// A file's length in seconds from its header (WAV and AIFF chunk sizes,
/// FLAC's STREAMINFO, MP3's Xing/Info header, MP4's tables): a few
/// kilobytes read, not the file decoded. None when the header does not
/// say or the file is not one the general decoders read.
pub fn probe_duration(path: &Path) -> Option<f64> {
    probe_source(Box::new(File::open(path).ok()?), &ext_of(path))
}

fn probe_source(src: Box<dyn MediaSource>, ext: &str) -> Option<f64> {
    let format = open_format(src, ext)?;
    let t = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)?;
    let frames = total_frames(&t.codec_params)?;
    Some(frames as f64 / t.codec_params.sample_rate? as f64)
}

/// A packet's time as a frame. Most files count in frames; Matroska in
/// milliseconds.
fn to_frame(p: &CodecParameters, ts: u64) -> u64 {
    match (p.time_base, p.sample_rate) {
        (Some(tb), Some(rate)) => {
            let t = tb.calc_time(ts);
            ((t.seconds as f64 + t.frac) * rate as f64).round() as u64
        }
        _ => ts,
    }
}

/// The whole length in frames, when the header says.
fn total_frames(p: &CodecParameters) -> Option<u64> {
    p.sample_rate.filter(|&r| r > 0)?;
    p.n_frames.map(|n| to_frame(p, n)).filter(|&n| n > 0)
}

/// How long [`read_overview`] may take.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Budget {
    /// Decoding from the start goes on this long; the rest of a longer
    /// file is then sampled, a packet at each part not read yet.
    pub sequential: Duration,
    /// All reading stops after this long; what was not read stays empty.
    pub total: Duration,
}

impl Default for Budget {
    fn default() -> Self {
        Budget {
            sequential: Duration::from_millis(350),
            total: Duration::from_secs(4),
        }
    }
}

/// Packets read at most to get from where a seek landed to the sound there.
const MAX_PASSED: usize = 800;

/// Folds interleaved `samples` (`ch` channels) starting at frame `start`
/// into `peaks` ((min, max) pairs) spread over `total` frames.
fn fold(peaks: &mut [f32], total: u64, start: u64, samples: &[f32], ch: usize) {
    let n = (peaks.len() / 2) as u64;
    let frames = (samples.len() / ch.max(1)) as u64;
    let end = (start + frames).min(total);
    let mut f = start;
    while f < end {
        let b = f * n / total;
        // The first frame of the next bucket.
        let next = ((b + 1) * total).div_ceil(n).min(end);
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for &v in &samples[((f - start) as usize) * ch..((next - start) as usize) * ch] {
            lo = lo.min(v);
            hi = hi.max(v);
        }
        let i = 2 * b as usize;
        if peaks[i].is_nan() {
            peaks[i] = lo;
            peaks[i + 1] = hi;
        } else {
            peaks[i] = peaks[i].min(lo);
            peaks[i + 1] = peaks[i + 1].max(hi);
        }
        f = next.max(f + 1);
    }
}

/// A coarse picture of a file's sound: `buckets` (min, max) pairs over its
/// whole length, its channels together, NaN where nothing was read.
///
/// The file is decoded from the start for `budget.sequential`; the rest of
/// a longer one is sampled by seeking to each bucket not filled yet and
/// decoding a packet there, until `budget.total`. `out(peaks, seconds,
/// done)` is called as it fills (`seconds` the exact length, once the whole
/// file was decoded) and once more at the end with `done`; reading stops
/// early when it returns false or `cancel` is set. A file whose header
/// gives no length is decoded from the start only, and pictured at the end
/// if it was read whole. None when the file cannot be decoded at all.
pub fn read_overview(
    path: &Path,
    buckets: usize,
    budget: Budget,
    cancel: &AtomicBool,
    mut out: impl FnMut(&[f32], Option<f64>, bool) -> bool,
) -> Option<()> {
    let began = Instant::now();
    let buckets = buckets.max(1);
    let mut format = open_format(Box::new(File::open(path).ok()?), &ext_of(path))?;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)?
        .clone();
    let id = track.id;
    let params = track.codec_params;
    let make = || {
        symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .ok()
    };
    let mut decoder = make()?;
    let rate = params.sample_rate.unwrap_or(0).max(1) as u64;
    // Packet times to frames.
    let to_frame = |ts: u64| to_frame(&params, ts);
    let total = total_frames(&params);
    // No length known: fixed blocks, spread over the buckets at the end.
    const BLOCK: u64 = 4096;
    let mut blocks: Vec<f32> = Vec::new();
    let mut peaks = vec![f32::NAN; 2 * buckets];
    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut pos: u64 = 0;
    // Seeking from bucket to bucket, after the sequential part.
    let mut sampling = false;
    let mut next_bucket = 0usize;
    // The frame last sought, its packet not decoded yet, and how many
    // packets went by looking for it.
    let mut sought: Option<u64> = None;
    let mut passed = 0usize;
    let mut seek_failed = false;
    let mut errors = 0usize;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Some(());
        }
        if began.elapsed() > budget.total {
            break;
        }
        if let Some(total) = total {
            if !sampling && !seek_failed && began.elapsed() > budget.sequential {
                sampling = true;
                next_bucket = (pos * buckets as u64 / total) as usize;
            }
            if sampling && sought.is_none() {
                while next_bucket < buckets && !peaks[2 * next_bucket].is_nan() {
                    next_bucket += 1;
                }
                if next_bucket >= buckets {
                    break;
                }
                let frame = next_bucket as u64 * total / buckets as u64;
                let time = Time::new(frame / rate, (frame % rate) as f64 / rate as f64);
                let to = SeekTo::Time {
                    time,
                    track_id: Some(id),
                };
                if format.seek(SeekMode::Coarse, to).is_err() {
                    // Not seekable after all: on from where it was.
                    seek_failed = true;
                    sampling = false;
                    let back = SeekTo::Time {
                        time: Time::new(pos / rate, (pos % rate) as f64 / rate as f64),
                        track_id: Some(id),
                    };
                    let _ = format.seek(SeekMode::Coarse, back);
                    decoder.reset();
                    continue;
                }
                decoder.reset();
                next_bucket += 1;
                sought = Some(frame);
                passed = 0;
            }
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                if sampling {
                    sought = None;
                    continue;
                }
                // The whole file decoded: its exact length too.
                let secs = (pos > 0).then(|| pos as f64 / rate as f64);
                finish(&mut peaks, &blocks, total, secs, &mut out);
                return Some(());
            }
            Err(SymError::ResetRequired) => {
                decoder = make()?;
                continue;
            }
            Err(SymError::DecodeError(_)) if sampling || errors < 100 => {
                errors += usize::from(!sampling);
                sought = None;
                continue;
            }
            Err(_) => break,
        };
        // In a video a seek lands among the picture's packets, and may land
        // well before the place asked for: on to the sound's packet there.
        if let Some(frame) = sought {
            passed += 1;
            if passed > MAX_PASSED {
                sought = None;
                continue;
            }
            if packet.track_id() == id && to_frame(packet.ts() + packet.dur()) < frame {
                continue;
            }
        }
        if packet.track_id() != id {
            continue;
        }
        let at = if sampling { to_frame(packet.ts()) } else { pos };
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymError::DecodeError(_)) | Err(SymError::IoError(_))
                if sampling || errors < 100 =>
            {
                errors += usize::from(!sampling);
                // (Sampling, the next packet may do: some codecs need the
                // one before.)
                continue;
            }
            Err(_) => break,
        };
        sought = None;
        let spec = *decoded.spec();
        let ch = spec.channels.count().max(1);
        let buf = match &mut sample_buf {
            Some(b) if b.capacity() >= decoded.capacity() * ch => b,
            _ => sample_buf.insert(SampleBuffer::new(decoded.capacity() as u64, spec)),
        };
        buf.copy_interleaved_ref(decoded);
        let s = buf.samples();
        let frames = (s.len() / ch) as u64;
        match total {
            Some(total) => fold(&mut peaks, total, at, s, ch),
            None => {
                for (k, frame) in s.chunks_exact(ch).enumerate() {
                    let b = ((pos + k as u64) / BLOCK) as usize;
                    if blocks.len() <= 2 * b {
                        blocks.resize(2 * b + 2, f32::NAN);
                    }
                    for &v in frame {
                        if blocks[2 * b].is_nan() {
                            blocks[2 * b] = v;
                            blocks[2 * b + 1] = v;
                        }
                        blocks[2 * b] = blocks[2 * b].min(v);
                        blocks[2 * b + 1] = blocks[2 * b + 1].max(v);
                    }
                }
            }
        }
        if !sampling {
            pos += frames;
        }
        if total.is_some() && !out(&peaks, None, false) {
            return Some(());
        }
    }
    // Out of time (or the rest unreadable): what was read.
    finish(&mut peaks, &blocks, total, None, &mut out);
    Some(())
}

fn finish(
    peaks: &mut [f32],
    blocks: &[f32],
    total: Option<u64>,
    secs: Option<f64>,
    out: &mut impl FnMut(&[f32], Option<f64>, bool) -> bool,
) {
    if total.is_none() {
        // The blocks spread over the buckets, only when all was read.
        if secs.is_none() || blocks.is_empty() {
            out(&[], secs, true);
            return;
        }
        let nb = (blocks.len() / 2) as u64;
        for b in 0..nb as usize {
            let pair = &blocks[2 * b..2 * b + 2];
            if !pair[0].is_nan() {
                fold(peaks, nb, b as u64, pair, 2);
            }
        }
    }
    out(peaks, secs, true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{export_buffer, Container, Meta, Options, SampleFormat};
    use af2_core::AudioBuffer;
    use std::io::{Read, Seek, SeekFrom};
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU64;
    use std::sync::Arc;

    /// A file that counts the bytes read from it.
    struct Counting(File, Arc<AtomicU64>);

    impl Read for Counting {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            let n = self.0.read(b)?;
            self.1.fetch_add(n as u64, Ordering::Relaxed);
            Ok(n)
        }
    }

    impl Seek for Counting {
        fn seek(&mut self, p: SeekFrom) -> std::io::Result<u64> {
            self.0.seek(p)
        }
    }

    impl MediaSource for Counting {
        fn is_seekable(&self) -> bool {
            true
        }
        fn byte_len(&self) -> Option<u64> {
            self.0.metadata().ok().map(|m| m.len())
        }
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("af2-peek-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d.join(name)
    }

    /// A tone growing from silence to full over `secs`.
    fn swell(rate: u32, channels: usize, secs: f64) -> AudioBuffer {
        let frames = (rate as f64 * secs) as usize;
        let mut b = AudioBuffer::new(rate, channels, frames);
        for ch in &mut b.channels {
            for (i, x) in ch.iter_mut().enumerate() {
                let amp = i as f32 / frames as f32;
                *x = 0.9 * amp * (i as f32 * 0.05).sin();
            }
        }
        b
    }

    fn write(name: &str, container: Container, format: SampleFormat, b: &AudioBuffer) -> PathBuf {
        let p = tmp(name);
        let opts = Options {
            container,
            format,
            dither: false,
            ..Default::default()
        };
        export_buffer(&p, b, &opts, &Meta::default()).unwrap();
        p
    }

    /// The length from the header, and the bytes read to find it.
    fn probe_counting(path: &Path) -> (Option<f64>, u64) {
        let n = Arc::new(AtomicU64::new(0));
        let src = Counting(File::open(path).unwrap(), n.clone());
        (
            probe_source(Box::new(src), &ext_of(path)),
            n.load(Ordering::Relaxed),
        )
    }

    #[test]
    fn the_length_comes_from_the_header_not_the_whole_file() {
        let wav = write(
            "long.wav",
            Container::Wav,
            SampleFormat::I16,
            &swell(44_100, 2, 120.0),
        );
        let size = std::fs::metadata(&wav).unwrap().len();
        let (secs, read) = probe_counting(&wav);
        assert_eq!(secs, Some(120.0));
        assert!(read < size / 50, "read {read} of {size}");
        assert_eq!(probe_duration(&wav), Some(120.0));

        let flac = write(
            "long.flac",
            Container::Flac,
            SampleFormat::I16,
            &swell(48_000, 1, 90.0),
        );
        let size = std::fs::metadata(&flac).unwrap().len();
        let (secs, read) = probe_counting(&flac);
        assert_eq!(secs, Some(90.0));
        assert!(read < size / 4, "read {read} of {size}");
    }

    #[test]
    fn an_mp3_length_matches_what_opening_it_gives() {
        let mp3 = write(
            "long.mp3",
            Container::Mp3,
            SampleFormat::I16,
            &swell(44_100, 2, 60.0),
        );
        let size = std::fs::metadata(&mp3).unwrap().len();
        let (secs, read) = probe_counting(&mp3);
        let decoded = crate::decode_file(&mp3).unwrap();
        let whole = decoded.frames() as f64 / decoded.rate as f64;
        let secs = secs.expect("the info header gives the length");
        assert!((secs - whole).abs() < 0.001, "{secs} vs {whole}");
        assert!(read < size / 4, "read {read} of {size}");
    }

    #[test]
    fn a_file_that_is_not_audio_has_no_length() {
        let p = tmp("notes.txt");
        std::fs::write(&p, "not audio").unwrap();
        assert_eq!(probe_duration(&p), None);
        assert_eq!(probe_duration(&tmp("missing.wav")), None);
        let never = AtomicBool::new(false);
        assert!(read_overview(&p, 16, Budget::default(), &never, |_, _, _| true).is_none());
    }

    fn overview(path: &Path, buckets: usize, budget: Budget) -> (Vec<f32>, Option<f64>) {
        let mut last = (Vec::new(), None);
        read_overview(
            path,
            buckets,
            budget,
            &AtomicBool::new(false),
            |p, s, done| {
                if done {
                    last = (p.to_vec(), s);
                }
                true
            },
        )
        .unwrap();
        last
    }

    #[test]
    fn the_overview_fills_every_bucket_and_follows_the_sound() {
        let wav = write(
            "swell.wav",
            Container::Wav,
            SampleFormat::F32,
            &swell(8_000, 2, 10.0),
        );
        let (peaks, secs) = overview(&wav, 256, Budget::default());
        assert_eq!(peaks.len(), 512);
        assert_eq!(secs, Some(10.0));
        assert!(peaks.iter().all(|v| !v.is_nan()));
        let hi = |r: std::ops::Range<usize>| r.map(|b| peaks[2 * b + 1]).fold(f32::MIN, f32::max);
        let (quiet, loud) = (hi(0..8), hi(248..256));
        assert!(quiet < 0.05 && loud > 0.8, "{quiet} {loud}");
    }

    #[test]
    fn a_long_file_is_sampled_past_the_part_decoded_in_time() {
        // No time to decode from the start: every bucket is still reached
        // by seeking, and the far end is as loud as it should be.
        let flac = write(
            "sampled.flac",
            Container::Flac,
            SampleFormat::I16,
            &swell(44_100, 1, 60.0),
        );
        let budget = Budget {
            sequential: Duration::ZERO,
            total: Duration::from_secs(10),
        };
        let t = Instant::now();
        let (peaks, secs) = overview(&flac, 64, budget);
        assert_eq!(secs, None, "not decoded whole");
        let filled = peaks.chunks(2).filter(|p| !p[0].is_nan()).count();
        assert!(filled >= 60, "{filled} of 64 filled");
        assert!(peaks[127] > 0.8, "{}", peaks[127]);
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    }

    /// A Matroska file of `secs` seconds: a picture track's packets (not
    /// real ones) and an MP3 sound growing louder, a second to a cluster,
    /// each starting with its pictures, as a video does.
    fn video(name: &str, secs: u32) -> PathBuf {
        let mp3 = write(
            "sound.mp3",
            Container::Mp3,
            SampleFormat::I16,
            &swell(48_000, 1, secs as f64),
        );
        let mut from = open_format(Box::new(File::open(mp3).unwrap()), "mp3").unwrap();
        // (time in milliseconds, its bytes)
        let mut packets = Vec::new();
        while let Ok(p) = from.next_packet() {
            packets.push((p.ts() / 48, p.data.to_vec()));
        }
        fn el(id: &[u8], body: &[u8]) -> Vec<u8> {
            let mut v = id.to_vec();
            v.extend((body.len() as u64 | 1 << 56).to_be_bytes());
            v.extend(body);
            v
        }
        fn num(id: &[u8], n: u64) -> Vec<u8> {
            el(id, &n.to_be_bytes())
        }
        let text = |id: &[u8], t: &str| el(id, t.as_bytes());
        let head = [
            num(&[0x42, 0x86], 1),
            num(&[0x42, 0xF7], 1),
            num(&[0x42, 0xF2], 4),
            num(&[0x42, 0xF3], 8),
            text(&[0x42, 0x82], "matroska"),
            num(&[0x42, 0x87], 4),
            num(&[0x42, 0x85], 2),
        ]
        .concat();
        // Times in milliseconds.
        let info = [
            num(&[0x2A, 0xD7, 0xB1], 1_000_000),
            el(&[0x44, 0x89], &(secs as f64 * 1000.0).to_be_bytes()),
        ]
        .concat();
        let picture = [
            num(&[0xD7], 1),
            num(&[0x73, 0xC5], 1),
            num(&[0x83], 1),
            text(&[0x86], "V_UNCOMPRESSED"),
            el(&[0xE0], &[num(&[0xB0], 32), num(&[0xBA], 32)].concat()),
        ]
        .concat();
        let sound = [
            num(&[0xD7], 2),
            num(&[0x73, 0xC5], 2),
            num(&[0x83], 2),
            text(&[0x86], "A_MPEG/L3"),
            el(
                &[0xE1],
                &[
                    el(&[0xB5], &48000f64.to_be_bytes()),
                    num(&[0x9F], 1),
                ]
                .concat(),
            ),
        ]
        .concat();
        let tracks = [el(&[0xAE], &picture), el(&[0xAE], &sound)].concat();
        let mut body = el(&[0x15, 0x49, 0xA9, 0x66], &info);
        body.extend(el(&[0x16, 0x54, 0xAE, 0x6B], &tracks));
        let block = |track: u8, at: u16, data: &[u8]| {
            let mut b = vec![0x80 | track];
            b.extend(at.to_be_bytes());
            b.push(0x80);
            b.extend(data);
            el(&[0xA3], &b)
        };
        for s in 0..secs {
            let mut c = num(&[0xE7], s as u64 * 1000);
            for k in 0..25u16 {
                c.extend(block(1, k * 40, &[0; 500]));
            }
            for (at, data) in packets.iter().filter(|p| p.0 / 1000 == s as u64) {
                c.extend(block(2, (at % 1000) as u16, data));
            }
            body.extend(el(&[0x1F, 0x43, 0xB6, 0x75], &c));
        }
        let p = tmp(name);
        let all = [el(&[0x1A, 0x45, 0xDF, 0xA3], &head), el(&[0x18, 0x53, 0x80, 0x67], &body)];
        std::fs::write(&p, all.concat()).unwrap();
        p
    }

    #[test]
    fn a_videos_pictures_leave_no_gaps_in_its_sound() {
        let p = video("video.mkv", 120);
        assert_eq!(probe_duration(&p), Some(120.0));
        let budget = Budget {
            sequential: Duration::ZERO,
            total: Duration::from_secs(10),
        };
        let (peaks, _) = overview(&p, 60, budget);
        let filled = peaks.chunks(2).filter(|p| !p[0].is_nan()).count();
        assert_eq!(filled, 60);
        for (b, p) in peaks.chunks(2).enumerate() {
            let want = 0.9 * b as f32 / 60.0;
            // (MP3 begun partway overshoots by up to a fifth.)
            assert!((p[1] - want).abs() < 0.03 + 0.2 * want, "{b}: {} {want}", p[1]);
        }
    }

    /// `AF2_PEEK=<audio or video file>`: how much of it is pictured in the
    /// usual time. (`-- --ignored --nocapture`)
    #[test]
    #[ignore]
    fn a_real_file_is_pictured() {
        let p = PathBuf::from(std::env::var("AF2_PEEK").expect("AF2_PEEK"));
        let t = Instant::now();
        let secs = probe_duration(&p);
        let header = t.elapsed();
        let (peaks, _) = overview(&p, 1024, Budget::default());
        let filled = peaks.chunks(2).filter(|p| !p[0].is_nan()).count();
        eprintln!("{secs:?} s (read in {header:?}), {filled} of 1024 in {:?}", t.elapsed());
        assert!(filled > 900);
    }

    #[test]
    fn cancelling_stops_the_overview() {
        let wav = write(
            "cancel.wav",
            Container::Wav,
            SampleFormat::I16,
            &swell(8_000, 1, 5.0),
        );
        let cancel = AtomicBool::new(false);
        let mut calls = 0;
        read_overview(&wav, 64, Budget::default(), &cancel, |_, _, done| {
            calls += 1;
            assert!(!done, "stopped before the end");
            cancel.store(true, Ordering::Relaxed);
            true
        })
        .unwrap();
        assert_eq!(calls, 1);
    }
}
