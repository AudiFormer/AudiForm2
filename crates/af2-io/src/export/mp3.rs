// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! A streaming MP3 writer on LAME (LGPL-2.0-or-later, built from source
//! by the `mp3lame-sys` crate): float frames go to the encoder block by
//! block, wider audio folded to stereo on the way. An ID3v2.3 tag comes
//! first (title, artist, album, year, comment, track, genre, and chapter
//! markers as CHAP/CTOC frames), and LAME's info tag (the Xing/LAME
//! frame, with the encoder delay and padding so players trim them) is
//! rewritten after the last frame.

use std::io::{Seek, SeekFrom, Write};

use mp3lame_encoder::{
    Bitrate, Builder, Encoder, FlushGap, InterleavedPcm, Mode, MonoPcm, Quality, VbrMode,
};
use serde::{Deserialize, Serialize};

use super::{MarkerOut, Tag};

/// The most channels an MP3 stream holds.
pub const MAX_CHANNELS: usize = 2;
/// Samples per channel in one MPEG-1 Layer III frame (MPEG-2 frames hold
/// half as many).
pub const FRAME: u64 = 1152;
/// The rates MP3 holds: MPEG-1, MPEG-2 and MPEG-2.5.
pub const RATES: [u32; 9] = [
    8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000,
];
/// The constant bitrates offered, kbps.
pub const CBR_KBPS: [u16; 6] = [96, 128, 160, 192, 256, 320];
/// LAME's -q: 2 is its "high quality" setting (what -h means).
const ENCODER_QUALITY: Quality = Quality::NearBest;

/// The rate written for a source or chosen rate: the nearest MP3 holds.
/// Above 48 kHz it is 44.1 kHz for the 44.1 family (88.2, 176.4 kHz)
/// and 48 kHz for the rest, which keeps the conversion simple.
pub fn nearest_rate(r: u32) -> u32 {
    if RATES.contains(&r) {
        return r;
    }
    if r > 48_000 {
        return if r.is_multiple_of(11_025) {
            44_100
        } else {
            48_000
        };
    }
    *RATES
        .iter()
        .min_by_key(|&&s| (s as i64 - r as i64).abs())
        .unwrap_or(&44_100)
}

/// Constant or variable bitrate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Mp3Mode {
    #[default]
    Cbr,
    Vbr,
}

impl Mp3Mode {
    pub const ALL: [Mp3Mode; 2] = [Mp3Mode::Cbr, Mp3Mode::Vbr];

    pub fn label(self) -> &'static str {
        match self {
            Mp3Mode::Cbr => "Constant bitrate (CBR)",
            Mp3Mode::Vbr => "Variable bitrate (VBR)",
        }
    }
}

/// How an MP3 is encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Mp3Settings {
    pub mode: Mp3Mode,
    /// CBR bitrate, kbps (one of `CBR_KBPS`).
    pub kbps: u16,
    /// VBR quality, 0 (V0, best) to 9 (V9, smallest).
    pub vbr_quality: u8,
}

impl Default for Mp3Settings {
    fn default() -> Self {
        Mp3Settings {
            mode: Mp3Mode::Cbr,
            kbps: 320,
            vbr_quality: 2,
        }
    }
}

/// LAME's usual average bitrates for V0 to V9 (stereo, 44.1 kHz music),
/// for the size estimate.
const VBR_AVERAGE_KBPS: [u16; 10] = [245, 225, 190, 175, 165, 130, 115, 100, 85, 65];

impl Mp3Settings {
    /// The bitrate written at `rate`: MPEG-2 rates (24 kHz and under) stop
    /// at 160 kbps.
    pub fn cbr_kbps(&self, rate: u32) -> u16 {
        // The dialog offers `CBR_KBPS`; a file being saved back keeps any
        // bitrate MP3 has (the nearest LAME takes).
        let k = ALL_KBPS
            .iter()
            .copied()
            .min_by_key(|&k| (k as i32 - self.kbps as i32).abs())
            .unwrap_or(320);
        if rate < 32_000 {
            k.min(160)
        } else {
            k.max(32)
        }
    }

    /// About how many kbps the file takes, for the size estimate.
    pub fn approx_kbps(&self, rate: u32, channels: usize) -> f64 {
        let k = match self.mode {
            Mp3Mode::Cbr => return self.cbr_kbps(rate) as f64,
            Mp3Mode::Vbr => VBR_AVERAGE_KBPS[self.vbr_quality.min(9) as usize] as f64,
        };
        // VBR spends less on mono and on narrower bands.
        let ch = if channels <= 1 { 0.6 } else { 1.0 };
        let r = (rate as f64 / 44_100.0).min(1.0);
        k * ch * r
    }

    /// "320 kbps CBR", "VBR V2".
    pub fn label(&self) -> String {
        match self.mode {
            Mp3Mode::Cbr => format!("{} kbps CBR", self.kbps),
            Mp3Mode::Vbr => format!("VBR V{}", self.vbr_quality.min(9)),
        }
    }
}

/// Every constant bitrate LAME takes, kbps.
pub const ALL_KBPS: [u16; 16] = [8, 16, 24, 32, 40, 48, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];

fn bitrate(kbps: u16) -> Bitrate {
    match kbps {
        8 => Bitrate::Kbps8,
        16 => Bitrate::Kbps16,
        24 => Bitrate::Kbps24,
        32 => Bitrate::Kbps32,
        40 => Bitrate::Kbps40,
        48 => Bitrate::Kbps48,
        64 => Bitrate::Kbps64,
        80 => Bitrate::Kbps80,
        96 => Bitrate::Kbps96,
        112 => Bitrate::Kbps112,
        128 => Bitrate::Kbps128,
        160 => Bitrate::Kbps160,
        192 => Bitrate::Kbps192,
        224 => Bitrate::Kbps224,
        256 => Bitrate::Kbps256,
        _ => Bitrate::Kbps320,
    }
}

fn vbr_quality(q: u8) -> Quality {
    match q {
        0 => Quality::Best,
        1 => Quality::SecondBest,
        2 => Quality::NearBest,
        3 => Quality::VeryNice,
        4 => Quality::Nice,
        5 => Quality::Good,
        6 => Quality::Decent,
        7 => Quality::Ok,
        8 => Quality::SecondWorst,
        _ => Quality::Worst,
    }
}

fn lerr<E: std::fmt::Debug>(what: &str) -> impl Fn(E) -> String + '_ {
    move |e| format!("MP3 {what}: {e:?}")
}

/// The ID3v2.3 tag: the text tags, and chapter markers as CHAP frames
/// listed in a CTOC. A chapter without a length runs to the next one, the
/// last to `end_ms` (the file's length, once known).
pub fn id3_tag(tags: &[(Tag, String)], markers: &[MarkerOut], end_ms: u32) -> Option<id3::Tag> {
    use id3::frame::{Chapter, Comment, Content, Frame, TableOfContents};
    use id3::TagLike;

    let mut t = id3::Tag::new();
    for (k, v) in tags {
        let v = v.trim();
        if v.is_empty() {
            continue;
        }
        match k {
            Tag::Title => t.add_frame(Frame::text("TIT2", v)),
            Tag::Artist => t.add_frame(Frame::text("TPE1", v)),
            Tag::Album => t.add_frame(Frame::text("TALB", v)),
            Tag::Genre => t.add_frame(Frame::text("TCON", v)),
            Tag::Track => t.add_frame(Frame::text("TRCK", v)),
            Tag::Copyright => t.add_frame(Frame::text("TCOP", v)),
            Tag::Software => t.add_frame(Frame::text("TSSE", v)),
            Tag::Date => {
                // ID3v2.3 has a four-digit year (TYER); a fuller date
                // keeps only its year.
                let year: String = v.chars().take_while(char::is_ascii_digit).collect();
                if year.len() == 4 {
                    t.add_frame(Frame::text("TYER", year))
                } else {
                    continue;
                }
            }
            Tag::Comment => t.add_frame(Frame::with_content(
                "COMM",
                Content::Comment(Comment {
                    lang: "eng".into(),
                    description: String::new(),
                    text: v.to_string(),
                }),
            )),
        };
    }
    let mut ch: Vec<&MarkerOut> = markers
        .iter()
        .filter(|m| m.chapter && m.time >= 0.0)
        .collect();
    ch.sort_by(|a, b| a.time.total_cmp(&b.time));
    let ms = |s: f64| (s * 1000.0).round().clamp(0.0, u32::MAX as f64) as u32;
    let mut ids = Vec::new();
    for (i, m) in ch.iter().enumerate() {
        let start = ms(m.time);
        let end = if m.length > 0.0 {
            ms(m.time + m.length)
        } else {
            ch.get(i + 1).map_or(end_ms, |n| ms(n.time))
        }
        .max(start);
        let id = format!("chp{i}");
        t.add_frame(Chapter {
            element_id: id.clone(),
            start_time: start,
            end_time: end,
            start_offset: u32::MAX,
            end_offset: u32::MAX,
            frames: vec![Frame::text("TIT2", m.name.clone())],
        });
        ids.push(id);
    }
    if !ids.is_empty() {
        t.add_frame(Frame::with_content(
            "CTOC",
            Content::TableOfContents(TableOfContents {
                element_id: "toc".into(),
                top_level: true,
                ordered: true,
                elements: ids,
                frames: Vec::new(),
            }),
        ));
    }
    let any = t.frames().next().is_some();
    any.then_some(t)
}

fn tag_bytes(t: &id3::Tag) -> Result<Vec<u8>, String> {
    let mut v = Vec::new();
    t.write_to(&mut v, id3::Version::Id3v23)
        .map_err(lerr("tag"))?;
    Ok(v)
}

/// An MP3 file being written. Takes interleaved float frames of
/// `in_channels`; more than two are folded to stereo.
pub struct Mp3Writer<W: Write + Seek> {
    w: W,
    enc: Encoder,
    rate: u32,
    in_ch: usize,
    out_ch: usize,
    out: Vec<u8>,
    fold: Vec<f32>,
    /// Where the audio starts (after the ID3 tag): LAME's info frame.
    audio_at: u64,
    bytes: u64,
    frames: u64,
    tags: Vec<(Tag, String)>,
    markers: Vec<MarkerOut>,
    tag_len: usize,
}

impl<W: Write + Seek> Mp3Writer<W> {
    pub fn new(
        mut w: W,
        rate: u32,
        in_channels: usize,
        settings: &Mp3Settings,
        tags: &[(Tag, String)],
        markers: &[MarkerOut],
    ) -> Result<Self, String> {
        if !RATES.contains(&rate) {
            return Err(format!(
                "MP3 holds 8 to 48 kHz; {rate} Hz has to be converted first."
            ));
        }
        if in_channels == 0 {
            return Err("Nothing to write: no channels.".into());
        }
        let out_ch = in_channels.min(MAX_CHANNELS);
        let mut b = Builder::new().ok_or("MP3: the encoder could not start (out of memory)")?;
        b.set_num_channels(out_ch as u8).map_err(lerr("channels"))?;
        b.set_sample_rate(rate).map_err(lerr("sample rate"))?;
        b.set_output_sample_rate(std::num::NonZeroU32::new(rate))
            .map_err(lerr("sample rate"))?;
        b.set_mode(if out_ch == 1 {
            Mode::Mono
        } else {
            Mode::JointStereo
        })
        .map_err(lerr("mode"))?;
        b.set_quality(ENCODER_QUALITY).map_err(lerr("quality"))?;
        match settings.mode {
            Mp3Mode::Cbr => {
                b.set_vbr_mode(VbrMode::Off).map_err(lerr("mode"))?;
                b.set_brate(bitrate(settings.cbr_kbps(rate)))
                    .map_err(lerr("bitrate"))?;
            }
            Mp3Mode::Vbr => {
                b.set_vbr_mode(VbrMode::Mtrh).map_err(lerr("mode"))?;
                b.set_vbr_quality(vbr_quality(settings.vbr_quality))
                    .map_err(lerr("VBR quality"))?;
            }
        }
        // The Xing/LAME info frame: length, seek table, delay and padding.
        b.set_to_write_vbr_tag(true).map_err(lerr("info tag"))?;
        let enc = b.build().map_err(lerr("settings"))?;

        // The ID3 tag goes first. Chapters' last end is not known yet: the
        // tag is written again at the end, the same size.
        let mut tag_len = 0;
        if let Some(t) = id3_tag(tags, markers, 0) {
            let v = tag_bytes(&t)?;
            w.write_all(&v).map_err(|e| e.to_string())?;
            tag_len = v.len();
        }
        Ok(Mp3Writer {
            w,
            enc,
            rate,
            in_ch: in_channels,
            out_ch,
            out: Vec::new(),
            fold: Vec::new(),
            audio_at: tag_len as u64,
            bytes: tag_len as u64,
            frames: 0,
            tags: tags.to_vec(),
            markers: markers.to_vec(),
            tag_len,
        })
    }

    /// The channels written (one or two).
    pub fn channels(&self) -> usize {
        self.out_ch
    }

    fn emit(&mut self) -> Result<(), String> {
        self.w.write_all(&self.out).map_err(|e| e.to_string())?;
        self.bytes += self.out.len() as u64;
        self.out.clear();
        Ok(())
    }

    /// Encodes interleaved float frames (full scale is 1.0).
    pub fn write(&mut self, interleaved: &[f32]) -> Result<(), String> {
        let n = interleaved.len() / self.in_ch;
        if n == 0 {
            return Ok(());
        }
        self.frames += n as u64;
        let pcm: &[f32] = if self.in_ch > MAX_CHANNELS {
            self.fold.clear();
            self.fold.reserve(n * 2);
            for f in interleaved.chunks_exact(self.in_ch) {
                let (mut l, mut r) = (0.0, 0.0);
                for (ci, s) in f.iter().enumerate() {
                    let (gl, gr) = super::fold_gains(ci);
                    l += s * gl;
                    r += s * gr;
                }
                self.fold.push(l);
                self.fold.push(r);
            }
            &self.fold
        } else {
            &interleaved[..n * self.in_ch]
        };
        self.out.clear();
        self.out
            .reserve(mp3lame_encoder::max_required_buffer_size(n));
        let r = if self.out_ch == 1 {
            self.enc.encode_to_vec(MonoPcm(pcm), &mut self.out)
        } else {
            self.enc.encode_to_vec(InterleavedPcm(pcm), &mut self.out)
        };
        r.map_err(lerr("encoding"))?;
        self.emit()
    }

    /// Flushes the last frames, writes the info frame over its place
    /// holder and the ID3 tag again with the chapters' end, and returns
    /// the writer and the file's size.
    pub fn finish(mut self) -> Result<(W, u64), String> {
        self.out.clear();
        self.out.reserve(7200 * 2);
        self.enc
            .flush_to_vec::<FlushGap>(&mut self.out)
            .map_err(lerr("flush"))?;
        self.emit()?;
        let mut info = Vec::with_capacity(self.enc.lame_tag_size().max(1));
        let werr = |e: std::io::Error| e.to_string();
        if self.enc.lame_tag_encode_to_vec(&mut info).is_some() {
            self.w.seek(SeekFrom::Start(self.audio_at)).map_err(werr)?;
            self.w.write_all(&info).map_err(werr)?;
        }
        if self.tag_len > 0 {
            let end_ms = (self.frames as f64 * 1000.0 / self.rate as f64).round() as u32;
            if let Some(t) = id3_tag(&self.tags, &self.markers, end_ms) {
                let v = tag_bytes(&t)?;
                if v.len() == self.tag_len {
                    self.w.seek(SeekFrom::Start(0)).map_err(werr)?;
                    self.w.write_all(&v).map_err(werr)?;
                }
            }
        }
        self.w.seek(SeekFrom::End(0)).map_err(werr)?;
        self.w.flush().map_err(werr)?;
        Ok((self.w, self.bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_go_to_the_nearest_mp3_holds() {
        assert_eq!(nearest_rate(44_100), 44_100);
        assert_eq!(nearest_rate(96_000), 48_000);
        assert_eq!(nearest_rate(88_200), 44_100);
        assert_eq!(nearest_rate(192_000), 48_000);
        assert_eq!(nearest_rate(176_400), 44_100);
        assert_eq!(nearest_rate(37_800), 32_000);
        assert_eq!(nearest_rate(46_000), 44_100);
    }

    #[test]
    fn mpeg2_rates_stop_at_160_kbps() {
        let s = Mp3Settings::default();
        assert_eq!(s.cbr_kbps(44_100), 320);
        assert_eq!(s.cbr_kbps(22_050), 160);
        assert_eq!(s.label(), "320 kbps CBR");
    }

    #[test]
    fn id3_carries_tags_and_chapters() {
        let tags = vec![
            (Tag::Title, "Song".to_string()),
            (Tag::Date, "1999-05-01".to_string()),
            (Tag::Track, "3/12".to_string()),
        ];
        let mk = |name: &str, time: f64| MarkerOut {
            name: name.into(),
            time,
            length: 0.0,
            chapter: true,
        };
        let t = id3_tag(&tags, &[mk("B", 2.0), mk("A", 0.0)], 5000).unwrap();
        use id3::TagLike;
        assert_eq!(t.title(), Some("Song"));
        assert_eq!(t.get("TYER").and_then(|f| f.content().text()), Some("1999"));
        assert_eq!(t.get("TRCK").and_then(|f| f.content().text()), Some("3/12"));
        let ch: Vec<(u32, u32)> = t.chapters().map(|c| (c.start_time, c.end_time)).collect();
        assert_eq!(ch, vec![(0, 2000), (2000, 5000)]);
        // The tag is the same size whatever the chapters' end.
        let a = tag_bytes(&id3_tag(&tags, &[mk("A", 0.0)], 0).unwrap()).unwrap();
        let b = tag_bytes(&id3_tag(&tags, &[mk("A", 0.0)], 123_456).unwrap()).unwrap();
        assert_eq!(a.len(), b.len());
        assert!(id3_tag(&[], &[], 0).is_none());
    }
}
