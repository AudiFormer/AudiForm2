// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Writing audio files: WAV (our own streaming RIFF/RF64 writer), FLAC
//! (`flacenc`), MP3 (LAME, through `mp3lame-encoder`), AIFF, CAF, AU and
//! Wave64 (our own, `pcm`), ALAC and AAC in M4A (`m4a`: our own muxer and
//! ALAC encoder; AAC by `rusty_aac`) and Ogg Opus (`opus-pure`), with
//! channel and sample-rate conversion on the way (the
//! length kept exact), dither for integer depths, an optional loudness
//! target with a true-peak ceiling, markers and tags, and a read-back
//! check of the finished file.

pub mod flac;
pub mod m4a;
pub mod mp3;
pub mod opus_out;
pub mod pcm;
pub mod source;
pub mod wav;

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use af2_core::AudioBuffer;
use serde::{Deserialize, Serialize};

/// File formats AudiForm 2 writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Container {
    #[default]
    Wav,
    Flac,
    Mp3,
    Aiff,
    /// Apple Lossless in an .m4a.
    Alac,
    /// AAC-LC in an .m4a.
    Aac,
    /// Opus in an Ogg file (.opus).
    Opus,
    /// Apple Core Audio Format: PCM with 64-bit sizes.
    Caf,
    /// Sony Wave64: WAV with 64-bit sizes.
    W64,
    /// Sun/NeXT .au.
    Au,
}

impl Container {
    pub const ALL: [Container; 10] = [
        Container::Wav,
        Container::Flac,
        Container::Mp3,
        Container::Aiff,
        Container::Alac,
        Container::Aac,
        Container::Opus,
        Container::Caf,
        Container::W64,
        Container::Au,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Container::Wav => "WAV",
            Container::Flac => "FLAC",
            Container::Mp3 => "MP3",
            Container::Aiff => "AIFF",
            Container::Alac => "ALAC (Apple Lossless)",
            Container::Aac => "AAC",
            Container::Opus => "Ogg Opus",
            Container::Caf => "CAF",
            Container::W64 => "Wave64",
            Container::Au => "AU",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Container::Wav => "wav",
            Container::Flac => "flac",
            Container::Mp3 => "mp3",
            Container::Aiff => "aiff",
            Container::Alac | Container::Aac => "m4a",
            Container::Opus => "opus",
            Container::Caf => "caf",
            Container::W64 => "w64",
            Container::Au => "au",
        }
    }

    /// The format a file name asks for by its extension. `.m4a` is taken
    /// as ALAC (lossless), never AAC, so nothing turns lossy unasked.
    pub fn from_path(p: &Path) -> Option<Container> {
        match p.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "wav" | "wave" | "bwf" | "rf64" => Some(Container::Wav),
            "flac" => Some(Container::Flac),
            "mp3" => Some(Container::Mp3),
            "aif" | "aiff" | "aifc" => Some(Container::Aiff),
            "m4a" => Some(Container::Alac),
            "opus" => Some(Container::Opus),
            "caf" => Some(Container::Caf),
            "w64" => Some(Container::W64),
            "au" | "snd" => Some(Container::Au),
            _ => None,
        }
    }

    /// As [`Container::from_path`], but a name whose extension is already
    /// `current`'s keeps `current` (`.m4a` stays AAC when AAC is chosen).
    pub fn from_path_keeping(p: &Path, current: Container) -> Option<Container> {
        let ext = p.extension()?.to_str()?.to_ascii_lowercase();
        if ext == current.extension() {
            return Some(current);
        }
        Container::from_path(p)
    }

    /// AAC and Opus go by a bitrate.
    pub fn has_kbps(self) -> bool {
        matches!(self, Container::Aac | Container::Opus)
    }

    /// The bitrates offered (kbps), for AAC and Opus.
    pub fn kbps_choices(self) -> &'static [u32] {
        match self {
            Container::Aac => &m4a::AAC_KBPS,
            Container::Opus => &opus_out::KBPS,
            _ => &[],
        }
    }

    /// The most channels written; wider audio folds to stereo.
    pub fn max_channels(self) -> Option<usize> {
        match self {
            Container::Mp3 => Some(mp3::MAX_CHANNELS),
            Container::Opus => Some(opus_out::MAX_CHANNELS),
            Container::Alac => Some(m4a::MAX_CHANNELS),
            Container::Aac => Some(m4a::AAC_MAX_CHANNELS),
            _ => None,
        }
    }

    pub fn formats(self) -> &'static [SampleFormat] {
        match self {
            Container::Wav => &[
                SampleFormat::U8,
                SampleFormat::I16,
                SampleFormat::I24,
                SampleFormat::F32,
            ],
            Container::Flac | Container::Alac => &[SampleFormat::I16, SampleFormat::I24],
            Container::Aiff | Container::Caf | Container::Au => {
                &[SampleFormat::I16, SampleFormat::I24, SampleFormat::F32]
            }
            Container::W64 => &[
                SampleFormat::U8,
                SampleFormat::I16,
                SampleFormat::I24,
                SampleFormat::F32,
            ],
            // Lossy: no bit depth of its own. The encoder takes the float
            // samples; decoders give them back as 16-bit or float.
            Container::Mp3 | Container::Aac | Container::Opus => &[SampleFormat::I16],
        }
    }

    /// Lossless formats keep every sample; MP3, AAC and Opus do not.
    pub fn is_lossy(self) -> bool {
        matches!(self, Container::Mp3 | Container::Aac | Container::Opus)
    }
}

/// How samples are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SampleFormat {
    U8,
    I16,
    #[default]
    I24,
    F32,
}

impl SampleFormat {
    pub fn bits(self) -> u16 {
        match self {
            SampleFormat::U8 => 8,
            SampleFormat::I16 => 16,
            SampleFormat::I24 => 24,
            SampleFormat::F32 => 32,
        }
    }

    pub fn bytes(self) -> usize {
        self.bits() as usize / 8
    }

    pub fn is_int(self) -> bool {
        self != SampleFormat::F32
    }

    pub fn label(self) -> &'static str {
        match self {
            SampleFormat::U8 => "8-bit",
            SampleFormat::I16 => "16-bit",
            SampleFormat::I24 => "24-bit",
            SampleFormat::F32 => "32-bit float",
        }
    }
}

/// The channels to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ChannelChoice {
    #[default]
    Keep,
    Mono,
    Stereo,
}

impl ChannelChoice {
    pub const ALL: [ChannelChoice; 3] = [
        ChannelChoice::Keep,
        ChannelChoice::Mono,
        ChannelChoice::Stereo,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ChannelChoice::Keep => "Keep",
            ChannelChoice::Mono => "Mono (mixed)",
            ChannelChoice::Stereo => "Stereo",
        }
    }

    pub fn count(self, source: usize) -> usize {
        match self {
            ChannelChoice::Keep => source,
            ChannelChoice::Mono => 1,
            ChannelChoice::Stereo => 2,
        }
    }
}

/// Sample rates offered (None keeps the source's).
pub const RATES: [Option<u32>; 6] = [
    None,
    Some(44_100),
    Some(48_000),
    Some(88_200),
    Some(96_000),
    Some(192_000),
];

/// A file tag, named as in Vorbis comments and RIFF INFO.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Tag {
    Title,
    Artist,
    Album,
    Comment,
    Date,
    Genre,
    Track,
    Copyright,
    Software,
}

impl Tag {
    pub const ALL: [Tag; 9] = [
        Tag::Title,
        Tag::Artist,
        Tag::Album,
        Tag::Comment,
        Tag::Date,
        Tag::Genre,
        Tag::Track,
        Tag::Copyright,
        Tag::Software,
    ];

    pub fn vorbis_name(self) -> &'static str {
        match self {
            Tag::Title => "TITLE",
            Tag::Artist => "ARTIST",
            Tag::Album => "ALBUM",
            Tag::Comment => "COMMENT",
            Tag::Date => "DATE",
            Tag::Genre => "GENRE",
            Tag::Track => "TRACKNUMBER",
            Tag::Copyright => "COPYRIGHT",
            Tag::Software => "ENCODER",
        }
    }
}

/// A loudness to reach, and the true peak not to pass.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LoudnessTarget {
    pub lufs: f64,
    pub true_peak_db: f64,
}

/// Named loudness targets.
pub const LOUDNESS_PRESETS: [(&str, LoudnessTarget); 3] = [
    (
        "EBU R128 (-23 LUFS, -1 dBTP)",
        LoudnessTarget {
            lufs: -23.0,
            true_peak_db: -1.0,
        },
    ),
    (
        "ATSC A/85 (-24 LUFS, -2 dBTP)",
        LoudnessTarget {
            lufs: -24.0,
            true_peak_db: -2.0,
        },
    ),
    (
        "Podcast (-16 LUFS, -1 dBTP)",
        LoudnessTarget {
            lufs: -16.0,
            true_peak_db: -1.0,
        },
    ),
];

/// Everything about how a file is written.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    pub container: Container,
    pub rate: Option<u32>,
    pub channels: ChannelChoice,
    pub format: SampleFormat,
    pub dither: bool,
    /// FLAC compression, 0 to 8.
    pub flac_level: u8,
    /// MP3 bitrate mode and quality.
    pub mp3: mp3::Mp3Settings,
    /// AAC and Opus bitrate, kbps.
    pub kbps: u32,
    pub loudness: Option<LoudnessTarget>,
    /// WAV speaker mask for more than two channels (None: the usual one).
    pub channel_mask: Option<u32>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            container: Container::Wav,
            rate: None,
            channels: ChannelChoice::Keep,
            format: SampleFormat::I24,
            dither: true,
            flac_level: 8,
            mp3: mp3::Mp3Settings::default(),
            kbps: 192,
            loudness: None,
            channel_mask: None,
        }
    }
}

impl Options {
    /// The format actually written (FLAC has no 8-bit or float here).
    pub fn effective_format(&self) -> SampleFormat {
        if self.container.formats().contains(&self.format) {
            self.format
        } else if self.format == SampleFormat::U8 {
            SampleFormat::I16
        } else {
            SampleFormat::I24
        }
    }

    /// Whether the audio must be whole in memory before writing (rate
    /// change or loudness); otherwise it can be written as it renders.
    pub fn needs_whole(&self, source_rate: u32) -> bool {
        self.loudness.is_some() || self.out_rate(source_rate) != source_rate
    }

    /// The rate written for a source at `source_rate`: the one chosen, or
    /// the source's; for MP3 the nearest rate it holds.
    pub fn out_rate(&self, source_rate: u32) -> u32 {
        let r = self.rate.unwrap_or(source_rate);
        match self.container {
            Container::Mp3 => mp3::nearest_rate(r),
            Container::Opus => opus_out::RATE,
            Container::Aac => m4a::aac_rate(r),
            _ => r,
        }
    }

    /// The channels written for a source of `source` channels (MP3 folds
    /// more than two to stereo).
    pub fn out_channels(&self, source: usize) -> usize {
        let n = self.channels.count(source);
        match self.container.max_channels() {
            Some(m) if n > m => 2,
            _ => n,
        }
    }
}

/// A marker to write, in seconds from the file's start.
#[derive(Debug, Clone, PartialEq)]
pub struct MarkerOut {
    pub name: String,
    pub time: f64,
    pub length: f64,
    /// A chapter: FLAC files also get it as `CHAPTERnnn` comments, which
    /// podcast apps and players read.
    pub chapter: bool,
}

/// The `CHAPTERnnn=HH:MM:SS.mmm` and `CHAPTERnnnNAME=` comments for the
/// chapter markers, in time order.
pub fn chapter_comments(markers: &[MarkerOut]) -> Vec<String> {
    let mut ch: Vec<&MarkerOut> = markers.iter().filter(|m| m.chapter).collect();
    ch.sort_by(|a, b| a.time.total_cmp(&b.time));
    ch.iter()
        .enumerate()
        .flat_map(|(i, m)| {
            let ms = (m.time.max(0.0) * 1000.0).round() as u64;
            let stamp = format!(
                "{:02}:{:02}:{:02}.{:03}",
                ms / 3_600_000,
                ms / 60_000 % 60,
                ms / 1000 % 60,
                ms % 1000
            );
            [
                format!("CHAPTER{:03}={stamp}", i + 1),
                format!("CHAPTER{:03}NAME={}", i + 1, m.name),
            ]
        })
        .collect()
}

/// Markers and tags for a file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Meta {
    pub markers: Vec<MarkerOut>,
    pub tags: Vec<(Tag, String)>,
}

/// What loudness normalisation did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnessResult {
    /// Before the change (None: too quiet or short to measure).
    pub measured_lufs: Option<f64>,
    pub gain_db: f64,
    pub result_lufs: Option<f64>,
    pub true_peak_db: f64,
    /// The gain was held back so the true peak stays under the ceiling.
    pub peak_limited: bool,
}

/// What an export wrote.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub path: PathBuf,
    pub frames: u64,
    pub rate: u32,
    pub channels: usize,
    pub bytes: u64,
    /// Samples over full scale (clipped in integer files).
    pub clipped: u64,
    /// Highest sample written, dBFS.
    pub peak_db: f64,
    pub loudness: Option<LoudnessResult>,
}

impl Report {
    /// A line about clipping, if there was any.
    pub fn clip_note(&self, float: bool) -> Option<String> {
        if self.clipped == 0 {
            return None;
        }
        Some(if float {
            format!(
                "The audio goes {:.1} dB over full scale ({} samples); the float file keeps it, but other formats would clip.",
                self.peak_db, self.clipped
            )
        } else {
            format!(
                "Clipped: {} samples went over full scale, by up to {:.1} dB.",
                self.clipped, self.peak_db
            )
        })
    }
}

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-10).log10()
}

// ----------------------------------------------------------- dither

/// Turns float samples into integers of a bit depth, with optional TPDF
/// dither of +-1 LSB (the difference of two uniform values).
#[derive(Debug, Clone)]
pub struct Quantizer {
    scale: f64,
    min: f64,
    max: f64,
    dither: bool,
    rng: u32,
}

impl Quantizer {
    pub fn new(bits: u16, dither: bool) -> Quantizer {
        let scale = (1u64 << (bits - 1)) as f64;
        Quantizer {
            scale,
            min: -scale,
            max: scale - 1.0,
            dither,
            rng: 0x2545_f491,
        }
    }

    fn uniform(&mut self) -> f64 {
        // xorshift32
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng as f64 / (u32::MAX as f64 + 1.0)
    }

    /// The next dither value, in LSBs: triangular, strictly inside +-1.
    pub fn noise(&mut self) -> f64 {
        self.uniform() - self.uniform()
    }

    /// True when every sample of `block` already sits exactly on this
    /// depth's grid (a 16-bit file written at 24 bits, say): dither would
    /// only add noise there, and fill the low bits FLAC otherwise drops
    /// for nothing, doubling the file.
    pub fn exact(&self, block: &[f32]) -> bool {
        block.iter().all(|&s| {
            let v = s as f64 * self.scale;
            v == v.round() && v >= self.min && v <= self.max
        })
    }

    /// Quantizes `block` into `out`: dithered, unless the block is already
    /// exact at this depth (then the integers are the samples themselves).
    pub fn quantize_block(&mut self, block: &[f32], out: &mut Vec<i32>) {
        if self.dither && self.exact(block) {
            out.extend(block.iter().map(|&s| (s as f64 * self.scale) as i32));
        } else {
            out.extend(block.iter().map(|&s| self.quantize(s)));
        }
    }

    pub fn quantize(&mut self, s: f32) -> i32 {
        let n = if self.dither { self.noise() } else { 0.0 };
        (s as f64 * self.scale + n)
            .round()
            .clamp(self.min, self.max) as i32
    }
}

// ----------------------------------------------------------- writing

enum Sink {
    Wav(wav::WavWriter<BufWriter<File>>),
    Flac(Box<flac::FlacWriter<BufWriter<File>>>),
    Mp3(Box<mp3::Mp3Writer<BufWriter<File>>>),
    Pcm(pcm::PcmWriter<BufWriter<File>>),
    M4a(Box<m4a::M4aWriter<BufWriter<File>>>),
    Opus(Box<opus_out::OpusWriter<BufWriter<File>>>),
}

/// Folds interleaved audio of `ch` channels to stereo (as `fold_gains`).
fn fold_stereo(src: &[f32], ch: usize, out: &mut Vec<f32>) {
    out.clear();
    for f in src.chunks_exact(ch) {
        let (mut l, mut r) = (0.0f32, 0.0f32);
        for (ci, &v) in f.iter().enumerate() {
            let (gl, gr) = fold_gains(ci);
            l += v * gl;
            r += v * gr;
        }
        out.push(l);
        out.push(r);
    }
}

/// An open file being written block by block.
pub struct Exporter {
    path: PathBuf,
    sink: Sink,
    format: SampleFormat,
    rate: u32,
    channels: usize,
    /// The channels in the file (MP3 folds more than two to stereo).
    out_channels: usize,
    quant: Option<Quantizer>,
    ints: Vec<i32>,
    /// Wider audio folded to stereo for a format that holds less (MP3
    /// folds by itself).
    fold: bool,
    folded: Vec<f32>,
    frames: u64,
    clipped: u64,
    peak: f32,
}

impl Exporter {
    /// Creates (or replaces) `path`. Markers and tags go in the header.
    pub fn create(
        path: &Path,
        container: Container,
        format: SampleFormat,
        rate: u32,
        channels: usize,
        opts: &Options,
        meta: &Meta,
    ) -> Result<Exporter, String> {
        let open_err = |e: std::io::Error| format!("Could not write {}: {e}", path.display());
        if channels == 0 || channels > u16::MAX as usize {
            return Err("Nothing to write: no channels.".into());
        }
        if container == Container::Flac && channels > flac::MAX_CHANNELS {
            return Err(format!(
                "FLAC holds at most {} channels; this has {channels}. Use WAV.",
                flac::MAX_CHANNELS
            ));
        }
        let file = BufWriter::with_capacity(1 << 20, File::create(path).map_err(open_err)?);
        let mut out_channels = channels;
        let sink = match container {
            Container::Wav => {
                let cues: Vec<wav::CuePoint> = meta
                    .markers
                    .iter()
                    .filter(|m| m.time >= 0.0)
                    .enumerate()
                    .filter_map(|(i, m)| {
                        let frame = (m.time * rate as f64).round();
                        (frame <= u32::MAX as f64).then(|| wav::CuePoint {
                            id: i as u32 + 1,
                            frame: frame as u32,
                            length: (m.length.max(0.0) * rate as f64)
                                .round()
                                .min(u32::MAX as f64) as u32,
                            label: m.name.clone(),
                        })
                    })
                    .collect();
                let spec = wav::WavSpec {
                    rate,
                    channels: channels as u16,
                    format,
                    channel_mask: opts.channel_mask,
                };
                Sink::Wav(wav::WavWriter::new(file, spec, &meta.tags, &cues).map_err(open_err)?)
            }
            Container::Flac => Sink::Flac(Box::new(flac::FlacWriter::with_comments(
                file,
                rate,
                channels,
                format.bits() as usize,
                opts.flac_level,
                &meta.tags,
                &chapter_comments(&meta.markers),
            )?)),
            Container::Mp3 => {
                let w = mp3::Mp3Writer::new(
                    file,
                    rate,
                    channels,
                    &opts.mp3,
                    &meta.tags,
                    &meta.markers,
                )?;
                out_channels = w.channels();
                Sink::Mp3(Box::new(w))
            }
            Container::Aiff | Container::Caf | Container::Au | Container::W64 => {
                let kind = match container {
                    Container::Aiff => pcm::Kind::Aiff,
                    Container::Caf => pcm::Kind::Caf,
                    Container::Au => pcm::Kind::Au,
                    _ => pcm::Kind::W64,
                };
                Sink::Pcm(pcm::PcmWriter::new(file, kind, rate, channels, format).map_err(open_err)?)
            }
            Container::Alac | Container::Aac => {
                out_channels = match container.max_channels() {
                    Some(m) if channels > m => 2,
                    _ => channels,
                };
                let w = if container == Container::Alac {
                    m4a::M4aWriter::alac(file, rate, out_channels, format.bits() as u32, &meta.tags)?
                } else {
                    m4a::M4aWriter::aac(file, rate, out_channels, opts.kbps, &meta.tags)?
                };
                Sink::M4a(Box::new(w))
            }
            Container::Opus => {
                if rate != opus_out::RATE {
                    return Err(format!("Opus is written at 48 kHz, not {rate} Hz."));
                }
                out_channels = channels.min(opus_out::MAX_CHANNELS);
                let w = opus_out::OpusWriter::new(file, out_channels, opts.kbps, &meta.tags)?;
                Sink::Opus(Box::new(w))
            }
        };
        Ok(Exporter {
            path: path.to_path_buf(),
            sink,
            format,
            rate,
            channels,
            out_channels,
            // The lossy encoders take the float samples as they are.
            quant: (format.is_int() && !container.is_lossy())
                .then(|| Quantizer::new(format.bits(), opts.dither)),
            ints: Vec::new(),
            fold: container != Container::Mp3 && out_channels != channels,
            folded: Vec::new(),
            frames: 0,
            clipped: 0,
            peak: 0.0,
        })
    }

    /// Writes interleaved float frames.
    pub fn push(&mut self, interleaved: &[f32]) -> Result<(), String> {
        for &s in interleaved {
            let a = s.abs();
            if a > 1.0 {
                self.clipped += 1;
            }
            if a > self.peak {
                self.peak = a;
            }
        }
        self.frames += (interleaved.len() / self.channels) as u64;
        let werr = |e: std::io::Error| format!("Could not write {}: {e}", self.path.display());
        let mut folded = std::mem::take(&mut self.folded);
        let interleaved: &[f32] = if self.fold {
            fold_stereo(interleaved, self.channels, &mut folded);
            &folded
        } else {
            interleaved
        };
        let r = match (&mut self.quant, &mut self.sink) {
            (_, Sink::Mp3(m)) => m.write(interleaved),
            (_, Sink::Opus(o)) => o.write(interleaved),
            (None, Sink::M4a(m)) => m.write_float(interleaved),
            (None, Sink::Wav(w)) => w.write_float(interleaved).map_err(werr),
            (None, Sink::Pcm(w)) => w.write_float(interleaved).map_err(werr),
            (Some(q), sink) => {
                self.ints.clear();
                q.quantize_block(interleaved, &mut self.ints);
                match sink {
                    Sink::Wav(w) => w.write_int(&self.ints).map_err(werr),
                    Sink::Pcm(w) => w.write_int(&self.ints).map_err(werr),
                    Sink::Flac(f) => f.write(&self.ints),
                    Sink::M4a(m) => m.write_int(&self.ints),
                    Sink::Mp3(m) => m.write(interleaved),
                    Sink::Opus(o) => o.write(interleaved),
                }
            }
            (None, Sink::Flac(_)) => Err("FLAC needs an integer depth".into()),
        };
        self.folded = folded;
        r
    }

    /// Pushes a whole buffer in blocks.
    pub fn push_buffer(&mut self, buf: &AudioBuffer) -> Result<(), String> {
        self.push_buffer_with(buf, &mut |_| true)
    }

    /// [`Exporter::push_buffer`], telling `tick` how far it is (0 to 1);
    /// stops with [`CANCELLED`] when that answers false.
    fn push_buffer_with(
        &mut self,
        buf: &AudioBuffer,
        tick: &mut dyn FnMut(f64) -> bool,
    ) -> Result<(), String> {
        const BLOCK: usize = 8192;
        let ch = buf.num_channels();
        let mut inter = Vec::with_capacity(BLOCK * ch);
        // Read in blocks: a packed channel stays packed.
        let mut block = vec![vec![0.0f32; BLOCK]; ch];
        let mut at = 0;
        while at < buf.frames() {
            let n = BLOCK.min(buf.frames() - at);
            for (b, c) in block.iter_mut().zip(&buf.channels) {
                c.read(at, &mut b[..n]);
            }
            inter.clear();
            for i in 0..n {
                inter.extend(block.iter().map(|b| b[i]));
            }
            self.push(&inter)?;
            at += n;
            if !tick(at as f64 / buf.frames() as f64) {
                return Err(CANCELLED.into());
            }
        }
        Ok(())
    }

    /// Finishes the file.
    pub fn finish(self) -> Result<Report, String> {
        let werr = |e: std::io::Error| format!("Could not write {}: {e}", self.path.display());
        let bytes = match self.sink {
            Sink::Wav(w) => w.finish().map_err(werr)?.1,
            Sink::Flac(f) => f.finish()?.1,
            Sink::Mp3(m) => {
                m.finish()
                    .map_err(|e| format!("Could not write {}: {e}", self.path.display()))?
                    .1
            }
            Sink::Pcm(w) => w.finish().map_err(werr)?.1,
            Sink::M4a(m) => m.finish()?.1,
            Sink::Opus(o) => o.finish()?.1,
        };
        let _ = (self.format, self.channels);
        Ok(Report {
            path: self.path,
            frames: self.frames,
            rate: self.rate,
            channels: self.out_channels,
            bytes,
            clipped: self.clipped,
            peak_db: db(self.peak as f64),
            loudness: None,
        })
    }
}

// ------------------------------------------------------- conversion

/// The left and right gains of channel `ci` when more than two fold to
/// stereo: centre and surrounds at -3 dB, no LFE.
pub fn fold_gains(ci: usize) -> (f32, f32) {
    let k = std::f32::consts::FRAC_1_SQRT_2;
    match ci {
        0 => (1.0, 0.0),
        1 => (0.0, 1.0),
        2 => (k, k),
        3 => (0.0, 0.0), // LFE
        i if i % 2 == 0 => (k, 0.0),
        _ => (0.0, k),
    }
}

/// Folds or widens to `n` channels. Surround folds to stereo with the
/// usual coefficients (`fold_gains`).
pub fn convert_channels(buf: &AudioBuffer, n: usize) -> AudioBuffer {
    let have = buf.num_channels();
    if have == n || have == 0 {
        return buf.clone();
    }
    if n == 2 && have > 2 {
        let frames = buf.frames();
        let mut l = vec![0.0f32; frames];
        let mut r = vec![0.0f32; frames];
        for (ci, c) in buf.channels.iter().enumerate() {
            let (gl, gr) = fold_gains(ci);
            for i in 0..frames {
                l[i] += c[i] * gl;
                r[i] += c[i] * gr;
            }
        }
        return AudioBuffer {
            rate: buf.rate,
            channels: vec![af2_core::Chan::from(l), af2_core::Chan::from(r)],
        };
    }
    af2_dsp::resample::remix(buf, n)
}

/// 4x oversampled peak (BS.1770 annex 2 style, 12 taps per phase),
/// linear. Quick enough for whole sessions.
pub fn true_peak(buf: &AudioBuffer) -> f32 {
    const PHASES: usize = 4;
    const TAPS: usize = 12;
    // Windowed-sinc polyphase interpolator; phase 0 is the sample itself.
    let mut coef = [[0f32; TAPS]; PHASES];
    for (p, row) in coef.iter_mut().enumerate() {
        let mut sum = 0.0;
        for (k, c) in row.iter_mut().enumerate() {
            let x = (k as f64 - (TAPS / 2) as f64 + 1.0) - p as f64 / PHASES as f64;
            let sinc = if x.abs() < 1e-12 {
                1.0
            } else {
                (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x)
            };
            let w = 0.5 + 0.5 * (std::f64::consts::PI * x / (TAPS as f64 / 2.0 + 1.0)).cos();
            *c = (sinc * w) as f32;
            sum += sinc * w;
        }
        for c in row.iter_mut() {
            *c /= sum as f32;
        }
    }
    let mut peak = 0f32;
    for ch in &buf.channels {
        for s in ch {
            peak = peak.max(s.abs());
        }
        if ch.len() < TAPS {
            continue;
        }
        for win in ch.windows(TAPS) {
            for row in &coef[1..] {
                let v: f32 = win.iter().zip(row).map(|(a, b)| a * b).sum();
                peak = peak.max(v.abs());
            }
        }
    }
    peak
}

/// Scales `buf` towards `target`, holding back so the true peak stays
/// at or under the ceiling.
pub fn apply_loudness(buf: &mut AudioBuffer, target: LoudnessTarget) -> LoudnessResult {
    let measured = af2_dsp::loudness::integrated_loudness(buf);
    let tp = true_peak(buf) as f64;
    let mut gain_db = measured.map_or(0.0, |m| target.lufs - m);
    let mut peak_limited = false;
    let tp_db = db(tp);
    if tp > 0.0 && tp_db + gain_db > target.true_peak_db {
        gain_db = target.true_peak_db - tp_db;
        peak_limited = measured.is_some();
    }
    let g = 10f64.powf(gain_db / 20.0) as f32;
    for c in &mut buf.channels {
        for s in c.iter_mut() {
            *s *= g;
        }
    }
    LoudnessResult {
        measured_lufs: measured,
        gain_db,
        result_lufs: measured.map(|m| m + gain_db),
        true_peak_db: tp_db + gain_db,
        peak_limited,
    }
}

/// Converts channels and rate (the length kept exact) and applies the
/// loudness target.
/// [`af2_dsp::resample::resample`] with each channel on its own thread:
/// the same samples, in about half the time for stereo (a 3.5-minute
/// 64 kHz mix took 16 s to convert for MP3 on one core).
#[cfg(test)]
fn resample(buf: &AudioBuffer, rate: u32) -> AudioBuffer {
    resample_with(buf, rate, &mut |_| true).expect("nothing cancels it")
}

/// [`resample`], telling `tick` how far it is (0 to 1); None when `tick`
/// answers false.
fn resample_with(
    buf: &AudioBuffer,
    rate: u32,
    tick: &mut dyn FnMut(f64) -> bool,
) -> Option<AudioBuffer> {
    use af2_dsp::resample::resample_channel_with;
    if buf.rate == rate {
        return Some(buf.clone());
    }
    let ratio = rate as f64 / buf.rate as f64;
    // The first channel (they all take as long) says how far it is.
    let stop = std::sync::atomic::AtomicBool::new(false);
    let going = &|| !stop.load(std::sync::atomic::Ordering::Relaxed);
    let channels: Option<Vec<af2_core::Chan>> = std::thread::scope(|sc| {
        let (first, rest) = buf.channels.split_first()?;
        let hs: Vec<_> = rest
            .iter()
            .map(|c| sc.spawn(move || resample_channel_with(c, ratio, &mut |_| going())))
            .collect();
        let a = resample_channel_with(first, ratio, tick);
        if a.is_none() {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        std::iter::once(a)
            .chain(hs.into_iter().map(|h| h.join().expect("resampling a channel")))
            .map(|c| c.map(af2_core::Chan::from))
            .collect()
    });
    Some(AudioBuffer {
        rate,
        channels: channels?,
    })
}

pub fn prepare(buf: &AudioBuffer, opts: &Options) -> (AudioBuffer, Option<LoudnessResult>) {
    let (out, loud) = prepare_cow(buf, opts);
    (out.into_owned(), loud)
}

/// [`prepare`], borrowing `buf` when nothing about it changes (a plain
/// WAV or FLAC export of a long file no longer copies all of it first).
fn prepare_cow<'a>(
    buf: &'a AudioBuffer,
    opts: &Options,
) -> (std::borrow::Cow<'a, AudioBuffer>, Option<LoudnessResult>) {
    prepare_with(buf, opts, &mut |_| true).expect("nothing cancels it")
}

/// [`prepare_cow`], telling `tick` how far it is; None when that answers
/// false.
fn prepare_with<'a>(
    buf: &'a AudioBuffer,
    opts: &Options,
    tick: &mut dyn FnMut(f64) -> bool,
) -> Option<(std::borrow::Cow<'a, AudioBuffer>, Option<LoudnessResult>)> {
    use std::borrow::Cow;
    let n = opts.out_channels(buf.num_channels());
    let mut out = if n == buf.num_channels() || buf.num_channels() == 0 {
        Cow::Borrowed(buf)
    } else {
        Cow::Owned(convert_channels(buf, n))
    };
    let r = opts.out_rate(buf.rate);
    if r != out.rate {
        let want = (buf.frames() as f64 * r as f64 / buf.rate as f64).round() as usize;
        let mut o = resample_with(&out, r, tick)?;
        for c in &mut o.channels {
            c.resize(want, 0.0);
        }
        out = Cow::Owned(o);
    }
    let loud = opts.loudness.map(|t| apply_loudness(out.to_mut(), t));
    Some((out, loud))
}

/// Writes `buf` to `path` as `opts` says, then checks the file reads
/// back at the right length.
pub fn export_buffer(
    path: &Path,
    buf: &AudioBuffer,
    opts: &Options,
    meta: &Meta,
) -> Result<Report, String> {
    export_buffer_with(path, buf, opts, meta, &mut |_| true)
}

/// What a stopped export returns.
pub const CANCELLED: &str = "Cancelled.";

/// [`export_buffer`], telling `tick` how far it is (0 to 1, converting,
/// writing and checking together); stops with [`CANCELLED`] when that
/// answers false (the file is then partly written).
pub fn export_buffer_with(
    path: &Path,
    buf: &AudioBuffer,
    opts: &Options,
    meta: &Meta,
    tick: &mut dyn FnMut(f64) -> bool,
) -> Result<Report, String> {
    // About where the time goes.
    let ready = if opts.out_rate(buf.rate) != buf.rate { 0.6 } else { 0.0 };
    let written = ready + (1.0 - ready) * 0.85;
    let (out, loud) =
        prepare_with(buf, opts, &mut |f| tick(f * ready)).ok_or_else(|| CANCELLED.to_string())?;
    let format = opts.effective_format();
    let mut ex = Exporter::create(
        path,
        opts.container,
        format,
        out.rate,
        out.num_channels(),
        opts,
        meta,
    )?;
    ex.push_buffer_with(&out, &mut |f| tick(ready + f * (written - ready)))?;
    let mut rep = ex.finish()?;
    rep.loudness = loud;
    readback_with(path, rep.frames, rep.channels, &mut |f| {
        tick(written + f * (1.0 - written))
    })?;
    Ok(rep)
}

/// Checks a written file decodes to `frames` frames of `channels`
/// channels, decoding packet by packet (nothing kept in memory). RF64
/// files are checked from their headers. MP3 is lossy and frame-based:
/// it has to decode, to within two frames of the length (the encoder
/// delay and padding trimmed by the LAME info tag).
pub fn readback_check(path: &Path, frames: u64, channels: usize) -> Result<(), String> {
    readback_with(path, frames, channels, &mut |_| true)
}

fn readback_with(
    path: &Path,
    frames: u64,
    channels: usize,
    tick: &mut dyn FnMut(f64) -> bool,
) -> Result<(), String> {
    use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
    use symphonia::core::errors::Error as SymError;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let fail = |m: String| format!("The check after saving failed for {}: {m}", path.display());
    if Container::from_path(path) == Some(Container::Wav) || path.extension().is_none() {
        if let Ok(info) = wav::inspect(path) {
            if info.channels as usize != channels {
                return Err(fail(format!(
                    "{} channels, expected {channels}",
                    info.channels
                )));
            }
            if info.frames() != frames {
                return Err(fail(format!("{} frames, expected {frames}", info.frames())));
            }
            if info.rf64 {
                return Ok(());
            }
        }
    }
    // The formats added beside WAV, FLAC and MP3 are read back the way the
    // app opens them (some, like .au, .w64 and Opus, are not Symphonia's).
    let by_ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    if let Some(ext) = by_ext.as_deref() {
        if matches!(ext, "aiff" | "aif" | "aifc" | "caf" | "au" | "snd" | "w64" | "m4a" | "opus") {
            let back = crate::decode_file(path).map_err(fail)?;
            if frames > 0 && back.num_channels() != channels {
                return Err(fail(format!("{} channels, expected {channels}", back.num_channels())));
            }
            // AAC frames are 1024 samples; a player without edit lists
            // may keep the encoder's delay and padding.
            let slack = if ext == "m4a" { 3 * m4a::AAC_FRAME as u64 } else { 0 };
            let got = back.frames() as u64;
            if got.abs_diff(frames) > slack {
                return Err(fail(format!("decoded {got} frames, expected {frames}")));
            }
            return Ok(());
        }
    }
    let lossy = Container::from_path(path) == Some(Container::Mp3);
    let file = File::open(path).map_err(|e| fail(e.to_string()))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(e) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(e);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions {
                enable_gapless: lossy,
                ..Default::default()
            },
            &MetadataOptions::default(),
        )
        .map_err(|e| fail(e.to_string()))?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| fail("no audio track".into()))?
        .clone();
    let mut dec = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions { verify: true })
        .map_err(|e| fail(e.to_string()))?;
    let mut got = 0u64;
    let mut got_ch = 0usize;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(fail(e.to_string())),
        };
        if packet.track_id() != track.id {
            continue;
        }
        let d = dec.decode(&packet).map_err(|e| fail(e.to_string()))?;
        got += d.frames() as u64;
        got_ch = d.spec().channels.count();
        if !tick((got as f64 / frames.max(1) as f64).min(1.0)) {
            return Err(CANCELLED.into());
        }
    }
    if frames > 0 && got_ch != channels {
        return Err(fail(format!("{got_ch} channels, expected {channels}")));
    }
    let slack = if lossy { 2 * mp3::FRAME } else { 0 };
    if got.abs_diff(frames) > slack {
        return Err(fail(format!("decoded {got} frames, expected {frames}")));
    }
    Ok(())
}

/// About how many bytes a file will take. `frames` counts at the rate
/// written; MP3 takes that rate as the one chosen, or else 48 kHz (see
/// `estimate_bytes_at`).
pub fn estimate_bytes(opts: &Options, frames: u64, channels: usize) -> u64 {
    estimate_bytes_at(opts, frames, opts.out_rate(48_000), channels)
}

/// The same for `frames` at `rate` (the rate written). MP3 goes by its
/// bitrate.
pub fn estimate_bytes_at(opts: &Options, frames: u64, rate: u32, channels: usize) -> u64 {
    if opts.container == Container::Mp3 {
        let kbps = opts.mp3.approx_kbps(rate, opts.out_channels(channels));
        let secs = frames as f64 / rate.max(1) as f64;
        return (secs * kbps * 1000.0 / 8.0) as u64 + 1024;
    }
    if opts.container.has_kbps() {
        let secs = frames as f64 / rate.max(1) as f64;
        return (secs * opts.kbps as f64 * 1000.0 / 8.0) as u64 + 4096;
    }
    let ch = opts.channels.count(channels) as u64;
    let pcm = frames * ch * opts.effective_format().bytes() as u64;
    match opts.container {
        Container::Wav | Container::Aiff | Container::Caf | Container::Au | Container::W64 => pcm + 100,
        // Typical music and speech land near 55-65 % of PCM.
        Container::Flac => pcm * (66 - opts.flac_level.min(8) as u64) / 100 + 8192,
        // ALAC packs a little less tightly than FLAC at its best.
        Container::Alac => pcm * 62 / 100 + 8192,
        Container::Mp3 | Container::Aac | Container::Opus => unreachable!("lossy sizes go by bitrate"),
    }
}

/// "12.3 MB" and the like.
pub fn human_bytes(b: u64) -> String {
    let b = b as f64;
    if b >= 1e9 {
        format!("{:.2} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.0} KB", b / 1e3)
    } else {
        format!("{b:.0} bytes")
    }
}

/// A name safe on every file system (no path separators or reserved
/// characters).
pub fn safe_file_name(s: &str) -> String {
    let t: String = s
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let t = t.trim().trim_end_matches('.').trim();
    if t.is_empty() {
        "Untitled".into()
    } else {
        t.to_string()
    }
}

/// A stem's file name: "Session - 01 Track.wav". `number` counts from 1
/// over the tracks that are written.
pub fn stem_file_name(session: &str, number: usize, track: &str, container: Container) -> String {
    format!(
        "{} - {number:02} {}.{}",
        safe_file_name(session),
        safe_file_name(track),
        container.extension()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, ch: usize, secs: f64, amp: f32) -> AudioBuffer {
        let n = (rate as f64 * secs) as usize;
        let mut b = AudioBuffer::new(rate, ch, n);
        for (ci, c) in b.channels.iter_mut().enumerate() {
            for (i, s) in c.iter_mut().enumerate() {
                let t = i as f64 / rate as f64;
                *s = amp
                    * ((2.0 * std::f64::consts::PI * (440.0 + 110.0 * ci as f64) * t).sin() as f32);
            }
        }
        b
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("af2-export-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d.join(name)
    }

    /// Music-like test audio: two tones, noise and a few silent stretches
    /// (which exercise ALAC's zero runs), held exactly on the 24-bit grid.
    fn music(rate: u32, ch: usize, secs: f64) -> AudioBuffer {
        let mut b = tone(rate, ch, secs, 0.4);
        let mut x: u32 = 99;
        for (ci, c) in b.channels.iter_mut().enumerate() {
            for (i, s) in c.iter_mut().enumerate() {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let noise = (x as f32 / u32::MAX as f32 - 0.5) * 0.05;
                *s += noise * (1.0 + ci as f32);
                if (i / 3000) % 7 == 3 {
                    *s = 0.0;
                }
                *s = (*s * 8_388_608.0).round() / 8_388_608.0;
            }
        }
        b
    }

    /// Every lossless format added (AIFF, CAF, AU, Wave64, ALAC) reads back
    /// sample for sample, at every depth it offers, mono and stereo; and the
    /// check after saving passes.
    #[test]
    fn new_lossless_formats_round_trip_bit_exact() {
        for c in [Container::Aiff, Container::Caf, Container::Au, Container::W64, Container::Alac] {
            for &format in c.formats() {
                for ch in [1usize, 2] {
                    let src = music(44_100, ch, 1.3);
                    let p = tmp(&format!("rt-{c:?}-{format:?}-{ch}.{}", c.extension()));
                    let opts = Options {
                        container: c,
                        format,
                        dither: false,
                        ..Default::default()
                    };
                    let rep = export_buffer(&p, &src, &opts, &Meta::default())
                        .unwrap_or_else(|e| panic!("{c:?} {format:?} {ch}: {e}"));
                    let back = crate::decode_file(&p).unwrap_or_else(|e| panic!("{c:?} {format:?} {ch}: {e}"));
                    assert_eq!(back.num_channels(), ch, "{c:?} {format:?}");
                    assert_eq!(back.frames(), src.frames(), "{c:?} {format:?} {ch}");
                    let mut q = Quantizer::new(format.bits(), false);
                    let scale = (1u64 << (format.bits() - 1)) as f32;
                    for ci in 0..ch {
                        for i in 0..src.frames() {
                            let want = if format.is_int() {
                                q.quantize(src.channels[ci][i]) as f32 / scale
                            } else {
                                src.channels[ci][i]
                            };
                            assert_eq!(back.channels[ci][i], want, "{c:?} {format:?} ch {ci} frame {i}");
                        }
                    }
                    if c == Container::Alac {
                        let pcm = (src.frames() * ch * format.bytes()) as u64;
                        assert!(rep.bytes < pcm * 9 / 10, "ALAC {format:?} {ch}: {} of {pcm} bytes", rep.bytes);
                    }
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
    }

    /// AAC and Opus: the right length (Opus exactly; AAC within its frame),
    /// rate and channels, and the level and the tone survive.
    #[test]
    fn aac_and_opus_keep_length_and_level() {
        for c in [Container::Aac, Container::Opus] {
            for ch in [1usize, 2] {
                let src = tone(48_000, ch, 2.0, 0.5);
                let p = tmp(&format!("lossy-{c:?}-{ch}.{}", c.extension()));
                let opts = Options {
                    container: c,
                    kbps: 192,
                    ..Default::default()
                };
                export_buffer(&p, &src, &opts, &Meta::default()).unwrap_or_else(|e| panic!("{c:?}: {e}"));
                let back = crate::decode_file(&p).unwrap_or_else(|e| panic!("{c:?}: {e}"));
                assert_eq!(back.rate, 48_000, "{c:?}");
                assert_eq!(back.num_channels(), ch, "{c:?}");
                let n = src.frames() as i64;
                let got = back.frames() as i64;
                let slack = if c == Container::Opus { 0 } else { 3 * 1024 };
                assert!((got - n).abs() <= slack, "{c:?} {ch}: {got} frames for {n}");
                // Compare RMS over the middle second (lined up from the
                // start; any delay left would show as a level drop).
                let rms = |x: &[f32]| (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt();
                let a = rms(&src.channels[0][24_000..72_000]);
                let b = rms(&back.channels[0][24_000..72_000]);
                let db = 20.0 * (b / a).log10();
                assert!(db.abs() < 0.5, "{c:?} {ch}: level off by {db:.2} dB");
                // And the waveform lines up: correlation near 1.
                let (x, y) = (&src.channels[0][24_000..72_000], &back.channels[0][24_000..72_000]);
                let dot: f64 = x.iter().zip(y).map(|(a, b)| *a as f64 * *b as f64).sum();
                let corr = dot / (rms(x) * rms(y) * x.len() as f64);
                assert!(corr > 0.98, "{c:?} {ch}: correlation {corr:.3}");
                let _ = std::fs::remove_file(&p);
            }
        }
    }

    /// Wider audio folds to stereo for ALAC, Opus and AAC beyond 6.
    #[test]
    fn surround_folds_to_stereo_where_it_must() {
        let src = tone(48_000, 6, 0.5, 0.3);
        for c in [Container::Alac, Container::Opus] {
            let p = tmp(&format!("fold-{c:?}.{}", c.extension()));
            let opts = Options {
                container: c,
                format: SampleFormat::I16,
                ..Default::default()
            };
            let rep = export_buffer(&p, &src, &opts, &Meta::default()).unwrap_or_else(|e| panic!("{c:?}: {e}"));
            assert_eq!(rep.channels, 2, "{c:?}");
            assert_eq!(crate::decode_file(&p).unwrap().num_channels(), 2, "{c:?}");
            let _ = std::fs::remove_file(&p);
        }
    }

    /// Writes each new format to `AF2_FMT_DIR`, with the expected samples
    /// as raw 32-bit (`.expect`), for checking with other decoders.
    #[test]
    #[ignore]
    fn write_new_formats_for_outside_check() {
        let Ok(dir) = std::env::var("AF2_FMT_DIR") else { return };
        let dir = PathBuf::from(dir);
        let src = music(48_000, 2, 3.0);
        for c in [Container::Aiff, Container::Caf, Container::Au, Container::W64, Container::Alac, Container::Aac, Container::Opus] {
            for &format in c.formats() {
                let name = format!("{c:?}-{format:?}");
                let p = dir.join(format!("{name}.{}", c.extension()));
                let opts = Options { container: c, format, dither: false, kbps: 192, ..Default::default() };
                export_buffer(&p, &src, &opts, &Meta::default()).unwrap();
                let mut q = Quantizer::new(format.bits(), false);
                let mut raw = Vec::new();
                for i in 0..src.frames() {
                    for ch in &src.channels {
                        let v = if format.is_int() && !c.is_lossy() {
                            (q.quantize(ch[i]) as i64) << (32 - format.bits())
                        } else {
                            (ch[i] as f64 * 2147483648.0).round().clamp(-2147483648.0, 2147483647.0) as i64
                        };
                        raw.extend_from_slice(&(v as i32).to_le_bytes());
                    }
                }
                std::fs::write(dir.join(format!("{name}.expect")), raw).unwrap();
            }
        }
    }

    /// File > Save reads each new format's codec and depth back from the
    /// file (an AAC .m4a stays AAC, an ALAC one ALAC).
    #[test]
    fn save_reads_back_how_each_new_format_was_written() {
        let src = tone(48_000, 2, 0.3, 0.3);
        for c in [Container::Aiff, Container::Caf, Container::Au, Container::Alac, Container::Aac, Container::Opus] {
            for &format in c.formats() {
                let p = tmp(&format!("src-{c:?}-{format:?}.{}", c.extension()));
                let opts = Options { container: c, format, ..Default::default() };
                export_buffer(&p, &src, &opts, &Meta::default()).unwrap();
                let got = source::source(&p).unwrap_or_else(|| panic!("{c:?} {format:?}: not recognised"));
                assert_eq!(got.container, c, "{c:?} {format:?}");
                if !c.is_lossy() {
                    assert_eq!(got.format, format, "{c:?}");
                }
                let _ = std::fs::remove_file(&p);
            }
        }
    }

    #[test]
    fn m4a_names_keep_the_chosen_codec() {
        let p = Path::new("Song.m4a");
        assert_eq!(Container::from_path(p), Some(Container::Alac));
        assert_eq!(Container::from_path_keeping(p, Container::Aac), Some(Container::Aac));
        assert_eq!(Container::from_path_keeping(Path::new("Song.aiff"), Container::Aac), Some(Container::Aiff));
    }

    #[test]
    fn dither_stays_within_one_lsb() {
        let mut q = Quantizer::new(16, true);
        let mut sum = 0.0;
        for _ in 0..100_000 {
            let n = q.noise();
            assert!(n.abs() < 1.0, "{n}");
            sum += n;
        }
        assert!((sum / 100_000.0).abs() < 0.01);
        // The written value is the rounded sample plus that noise: never
        // more than 1.5 LSB from the exact value, 0.5 without dither.
        let mut plain = Quantizer::new(16, false);
        for i in 0..20_000 {
            let s = (i as f32 * 0.000_37).sin() * 0.9;
            let exact = s as f64 * 32768.0;
            assert!((q.quantize(s) as f64 - exact).abs() <= 1.5);
            assert!((plain.quantize(s) as f64 - exact).abs() <= 0.5);
        }
        // Dither of silence never strays past one step.
        let mut q8 = Quantizer::new(8, true);
        assert!((0..10_000).all(|_| q8.quantize(0.0).abs() <= 1));
        // Full scale clamps.
        assert_eq!(plain.quantize(1.5), 32767);
        assert_eq!(plain.quantize(-1.5), -32768);
    }

    #[test]
    fn an_export_says_how_far_it_is_and_stops_when_told() {
        let dir = std::env::temp_dir().join(format!("af2-tick-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let b = tone(48_000, 2, 5.0, 0.5);
        for (name, rate) in [("a.flac", None), ("b.wav", None), ("c.flac", Some(44_100))] {
            let p = dir.join(name);
            let opts = Options {
                container: Container::from_path(&p).unwrap(),
                rate,
                ..Options::default()
            };
            let mut seen = Vec::new();
            export_buffer_with(&p, &b, &opts, &Meta::default(), &mut |f| {
                seen.push(f);
                true
            })
            .unwrap();
            assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{name}: never back");
            assert!(seen.last().unwrap() > &0.99, "{name}");
            assert!(seen.windows(2).all(|w| w[1] - w[0] < 0.25), "{name}: no big jumps");
            // Stopped while converting, writing and checking.
            for at in [0.3, 0.95] {
                let e = export_buffer_with(&p, &b, &opts, &Meta::default(), &mut |f| f < at);
                assert_eq!(e.err().as_deref(), Some(CANCELLED), "{name} at {at}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_plain_export_uses_the_audio_as_it_is() {
        use std::borrow::Cow;
        let b = tone(48_000, 2, 0.1, 0.5);
        let plain = Options::default();
        assert!(matches!(prepare_cow(&b, &plain).0, Cow::Borrowed(_)));
        let mp3 = Options { container: Container::Mp3, ..Options::default() };
        assert!(matches!(prepare_cow(&b, &mp3).0, Cow::Borrowed(_)), "48 kHz stereo suits MP3");
        let mono = Options { channels: ChannelChoice::Mono, ..Options::default() };
        let (m, _) = prepare_cow(&b, &mono);
        assert_eq!(m.num_channels(), 1);
        assert_eq!(*m, convert_channels(&b, 1));
        let slow = Options { rate: Some(44_100), ..Options::default() };
        let (r, _) = prepare_cow(&b, &slow);
        assert_eq!(r.rate, 44_100);
        assert_eq!(prepare(&b, &slow).0, *r);
    }

    #[test]
    fn channels_resample_in_parallel_to_the_same_samples() {
        let mut b = AudioBuffer::new(64_000, 2, 20_000);
        for i in 0..20_000 {
            b.channels[0][i] = (i as f32 * 0.013).sin() * 0.8;
            b.channels[1][i] = (i as f32 * 0.071).cos() * 0.3;
        }
        for r in [48_000, 44_100, 96_000] {
            assert_eq!(resample(&b, r), af2_dsp::resample::resample(&b, r), "{r}");
        }
    }

    #[test]
    fn loud_noise_in_24_bit_flac_stays_no_bigger_than_the_samples() {
        // Loud, nearly mono noise (as a distorted or cymbal-heavy mix can
        // be): flacenc once wrote some of its frames hundreds of times
        // bigger than the samples (a 150 s mix came out 224 MB, and the
        // check after saving could not read two of its frames back).
        let n = 4096 * 12;
        let mut rng = 0x1234_5678u32;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng as f32 / u32::MAX as f32 * 2.0 - 1.0
        };
        let mut src = AudioBuffer::new(44_100, 2, n);
        for (k, i) in (0..n).enumerate() {
            let amp = [0.1, 0.3, 0.5, 0.7][k / 4096 % 4];
            let v = next() * amp;
            src.channels[0][i] = v;
            src.channels[1][i] = v;
        }
        let p = tmp("loud-noise.flac");
        let opts = Options {
            container: Container::Flac,
            format: SampleFormat::I24,
            dither: false,
            ..Default::default()
        };
        let rep = export_buffer(&p, &src, &opts, &Meta::default()).expect("reads back whole");
        let raw = (n * 2 * 3) as u64;
        assert!(rep.bytes <= raw + raw / 20, "{} bytes for {raw} bytes of samples", rep.bytes);
        let back = crate::decode_file(&p).unwrap();
        assert_eq!(back.frames(), n);
        let mut q = Quantizer::new(24, false);
        for i in 0..n {
            assert_eq!(back.channels[0][i], q.quantize(src.channels[0][i]) as f32 / 8_388_608.0, "frame {i}");
        }
        let _ = std::fs::remove_file(&p);
    }

    /// A 16-bit file written as 24-bit FLAC with dither on comes out about
    /// as small as at 16 bits: its samples are already exact at 24, so no
    /// dither fills the low bits, and the encoder drops them. Bit for bit.
    #[test]
    fn sixteen_bit_audio_at_24_bits_takes_no_dither_and_stays_small() {
        let mut src = tone(44_100, 2, 3.0, 0.6);
        let mut x: u32 = 7;
        for ch in &mut src.channels {
            for s in ch.iter_mut() {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let noise = (x as f32 / u32::MAX as f32 - 0.5) * 0.02;
                *s = ((*s + noise) * 32768.0).round() / 32768.0;
            }
        }
        let size = |format, name: &str| {
            let p = tmp(name);
            let opts = Options {
                container: Container::Flac,
                format,
                dither: true,
                flac_level: 5,
                ..Default::default()
            };
            let rep = export_buffer(&p, &src, &opts, &Meta::default()).unwrap();
            let back = crate::decode_file(&p).unwrap();
            let _ = std::fs::remove_file(&p);
            (rep.bytes, back)
        };
        if let Ok(keep) = std::env::var("AF2_FLAC_KEEP") {
            let opts = Options {
                container: Container::Flac,
                format: SampleFormat::I24,
                dither: true,
                flac_level: 8,
                ..Default::default()
            };
            export_buffer(std::path::Path::new(&keep), &src, &opts, &Meta::default()).unwrap();
        }
        let (b16, _) = size(SampleFormat::I16, "exact16.flac");
        let (b24, back) = size(SampleFormat::I24, "exact24.flac");
        assert!(b24 < b16 + b16 / 10, "24-bit {b24} bytes against 16-bit {b16}");
        assert_eq!(back.channels, src.channels, "the samples themselves, undithered");
    }

    /// Loud constant and power-of-two signals (every low bit empty) still
    /// write, and read back bit for bit.
    #[test]
    fn flac_with_almost_every_low_bit_empty_writes() {
        for v in [0.25f32, 0.5, -0.5, 0.0] {
            let mut src = tone(48_000, 2, 0.2, 0.1);
            for ch in &mut src.channels {
                ch.iter_mut().for_each(|s| *s = v);
            }
            let p = tmp("flat24.flac");
            let opts = Options {
                container: Container::Flac,
                format: SampleFormat::I24,
                dither: false,
                ..Default::default()
            };
            export_buffer(&p, &src, &opts, &Meta::default()).unwrap_or_else(|e| panic!("{v}: {e}"));
            let back = crate::decode_file(&p).unwrap();
            let _ = std::fs::remove_file(&p);
            assert_eq!(back.channels, src.channels, "{v}");
        }
    }

    #[test]
    fn flac_round_trip_matches_samples() {
        let src = tone(44_100, 2, 1.3, 0.7);
        for (format, level) in [
            (SampleFormat::I16, 0u8),
            (SampleFormat::I16, 5),
            (SampleFormat::I24, 8),
        ] {
            let p = tmp(&format!("rt-{format:?}-{level}.flac"));
            let opts = Options {
                container: Container::Flac,
                format,
                dither: false,
                flac_level: level,
                ..Default::default()
            };
            let meta = Meta {
                tags: vec![(Tag::Title, "Round trip".into())],
                ..Default::default()
            };
            let rep = export_buffer(&p, &src, &opts, &meta).unwrap();
            assert_eq!(rep.frames, src.frames() as u64);
            let back = crate::decode_file(&p).unwrap();
            assert_eq!(back.rate, 44_100);
            assert_eq!(back.num_channels(), 2);
            assert_eq!(back.frames(), src.frames());
            // Lossless: exactly the quantised input.
            let mut q = Quantizer::new(format.bits(), false);
            let scale = (1u64 << (format.bits() - 1)) as f32;
            for i in 0..src.frames() {
                for c in 0..2 {
                    let want = q.quantize(src.channels[c][i]) as f32 / scale;
                    assert_eq!(back.channels[c][i], want, "{format:?} frame {i}");
                }
            }
            let bytes = std::fs::read(&p).unwrap();
            assert_eq!(&bytes[..4], b"fLaC");
            assert!(bytes.windows(16).any(|w| w == b"TITLE=Round trip"));
        }
    }

    fn rms(c: &[f32]) -> f64 {
        (c.iter().map(|&s| s as f64 * s as f64).sum::<f64>() / c.len().max(1) as f64).sqrt()
    }

    #[test]
    fn mp3_round_trip_length_and_level() {
        let src = tone(44_100, 2, 1.5, 0.5);
        for (i, mp3) in [
            mp3::Mp3Settings {
                mode: mp3::Mp3Mode::Cbr,
                kbps: 128,
                ..Default::default()
            },
            mp3::Mp3Settings {
                mode: mp3::Mp3Mode::Vbr,
                vbr_quality: 2,
                ..Default::default()
            },
        ]
        .into_iter()
        .enumerate()
        {
            let p = tmp(&format!("rt-{i}.mp3"));
            let opts = Options {
                container: Container::Mp3,
                mp3,
                ..Default::default()
            };
            let meta = Meta {
                tags: vec![
                    (Tag::Title, "Round trip".into()),
                    (Tag::Artist, "Band".into()),
                    (Tag::Date, "2026".into()),
                ],
                markers: vec![MarkerOut {
                    name: "Middle".into(),
                    time: 0.75,
                    length: 0.0,
                    chapter: true,
                }],
            };
            let rep = export_buffer(&p, &src, &opts, &meta).unwrap();
            assert_eq!((rep.frames, rep.channels, rep.rate), (66_150, 2, 44_100));
            let bytes = std::fs::read(&p).unwrap();
            assert_eq!(&bytes[..3], b"ID3");
            assert_eq!(rep.bytes, bytes.len() as u64);
            // The LAME info frame (Xing for VBR, Info for CBR) is there.
            assert!(bytes.windows(4).any(|w| w == b"Xing" || w == b"Info"));
            if mp3.mode == mp3::Mp3Mode::Cbr {
                // 1.5 s at 128 kbps is about 24 KB.
                assert!((20_000..30_000).contains(&bytes.len()), "{}", bytes.len());
            }
            let back = crate::decode_file(&p).unwrap();
            assert_eq!((back.rate, back.num_channels()), (44_100, 2));
            let d = back.frames() as i64 - src.frames() as i64;
            assert!(
                d.unsigned_abs() <= mp3::FRAME,
                "{:?}: {d} frames off",
                mp3.mode
            );
            // Lossy, but the level holds (within half a dB).
            for c in 0..2 {
                let a = db(rms(&src.channels[c]));
                let b = db(rms(&back.channels[c]));
                assert!(
                    (a - b).abs() < 0.5,
                    "{:?} ch {c}: {a:.2} vs {b:.2}",
                    mp3.mode
                );
            }
            let info = crate::meta::read_info(&p, 44_100);
            assert_eq!(info.tags.title.as_deref(), Some("Round trip"));
            assert_eq!(info.markers.len(), 1);
            assert_eq!(info.markers[0].name, "Middle");
            assert_eq!(info.markers[0].time, 0.75);
            assert!((info.markers[0].length - 0.75).abs() < 0.002);
        }
    }

    #[test]
    fn mp3_folds_surround_and_converts_the_rate() {
        // 5.1 at 96 kHz, kept: written as stereo at 48 kHz, as it renders
        // and from a whole buffer alike.
        let src = tone(96_000, 6, 0.5, 0.3);
        let opts = Options {
            container: Container::Mp3,
            ..Default::default()
        };
        assert!(opts.needs_whole(96_000));
        assert_eq!((opts.out_rate(96_000), opts.out_channels(6)), (48_000, 2));
        let p = tmp("fold.mp3");
        let rep = export_buffer(&p, &src, &opts, &Meta::default()).unwrap();
        assert_eq!((rep.rate, rep.channels, rep.frames), (48_000, 2, 24_000));
        let back = crate::decode_file(&p).unwrap();
        assert_eq!((back.rate, back.num_channels()), (48_000, 2));
        let src48 = tone(48_000, 6, 0.5, 0.3);
        let p = tmp("fold-stream.mp3");
        let mut w = Exporter::create(
            &p,
            Container::Mp3,
            SampleFormat::I16,
            48_000,
            6,
            &opts,
            &Meta::default(),
        )
        .unwrap();
        w.push_buffer(&src48).unwrap();
        let rep = w.finish().unwrap();
        assert_eq!(rep.channels, 2);
        readback_check(&p, rep.frames, rep.channels).unwrap();
        // Mono stays mono.
        let p = tmp("mono.mp3");
        let rep = export_buffer(&p, &tone(32_000, 1, 0.3, 0.5), &opts, &Meta::default()).unwrap();
        assert_eq!((rep.rate, rep.channels), (32_000, 1));
        assert_eq!(crate::decode_file(&p).unwrap().num_channels(), 1);
    }

    #[test]
    fn higher_levels_are_not_bigger() {
        let src = tone(48_000, 2, 2.0, 0.5);
        let size = |level| {
            let p = tmp(&format!("lvl-{level}.flac"));
            let opts = Options {
                container: Container::Flac,
                format: SampleFormat::I16,
                flac_level: level,
                ..Default::default()
            };
            export_buffer(&p, &src, &opts, &Meta::default())
                .unwrap()
                .bytes
        };
        assert!(size(8) <= size(0));
    }

    #[test]
    fn wav_export_converts_and_keeps_exact_length() {
        let src = tone(44_100, 6, 1.0, 0.3);
        let p = tmp("conv.wav");
        let opts = Options {
            rate: Some(48_000),
            channels: ChannelChoice::Stereo,
            format: SampleFormat::I16,
            ..Default::default()
        };
        let meta = Meta {
            markers: vec![MarkerOut {
                name: "Half".into(),
                time: 0.5,
                length: 0.25,
                chapter: false,
            }],
            ..Default::default()
        };
        let rep = export_buffer(&p, &src, &opts, &meta).unwrap();
        assert_eq!(rep.frames, 48_000);
        assert_eq!(rep.channels, 2);
        let info = wav::inspect(&p).unwrap();
        assert_eq!(info.cues[0].frame, 24_000);
        assert_eq!(info.cues[0].length, 12_000);
        assert_eq!(info.cues[0].label, "Half");
        let back = crate::decode_file(&p).unwrap();
        assert_eq!(
            (back.rate, back.num_channels(), back.frames()),
            (48_000, 2, 48_000)
        );
    }

    #[test]
    fn flac_carries_chapter_markers() {
        let src = tone(48_000, 2, 3.0, 0.5);
        let p = tmp("chapters.flac");
        let opts = Options {
            container: Container::Flac,
            format: SampleFormat::I16,
            ..Default::default()
        };
        let mk = |name: &str, time: f64, chapter: bool| MarkerOut {
            name: name.into(),
            time,
            length: 0.0,
            chapter,
        };
        let meta = Meta {
            markers: vec![
                mk("Interview", 1.5, true),
                mk("cue", 1.0, false),
                mk("Intro", 0.0, true),
            ],
            ..Default::default()
        };
        export_buffer(&p, &src, &opts, &meta).unwrap();
        let info = crate::meta::read_info(&p, 48_000);
        let names: Vec<(&str, f64)> = info
            .markers
            .iter()
            .map(|m| (m.name.as_str(), m.time))
            .collect();
        assert_eq!(names, vec![("Intro", 0.0), ("Interview", 1.5)]);
        assert_eq!(
            chapter_comments(&meta.markers)[2],
            "CHAPTER002=00:00:01.500"
        );
    }

    #[test]
    fn every_wav_depth_reads_back() {
        let src = tone(22_050, 1, 0.2, 0.5);
        for f in Container::Wav.formats() {
            let p = tmp(&format!("d-{f:?}.wav"));
            let opts = Options {
                format: *f,
                ..Default::default()
            };
            export_buffer(&p, &src, &opts, &Meta::default()).unwrap();
            let back = crate::decode_file(&p).unwrap();
            assert_eq!(back.frames(), src.frames());
            let tol = match f {
                SampleFormat::U8 => 0.02,
                SampleFormat::F32 => 1e-7,
                _ => 1e-3,
            };
            for i in (0..src.frames()).step_by(31) {
                assert!(
                    (back.channels[0][i] - src.channels[0][i]).abs() < tol,
                    "{f:?}"
                );
            }
        }
    }

    #[test]
    fn loudness_target_and_peak_ceiling() {
        // A quiet tone comes up to -16 LUFS.
        let mut b = tone(48_000, 2, 3.0, 0.05);
        let r = apply_loudness(
            &mut b,
            LoudnessTarget {
                lufs: -16.0,
                true_peak_db: -1.0,
            },
        );
        assert!(!r.peak_limited);
        let after = af2_dsp::loudness::integrated_loudness(&b).unwrap();
        assert!((after + 16.0).abs() < 0.1, "{after}");
        // A loud target the peaks cannot reach stops at the ceiling.
        let mut b = tone(48_000, 2, 3.0, 0.05);
        let r = apply_loudness(
            &mut b,
            LoudnessTarget {
                lufs: 0.0,
                true_peak_db: -1.0,
            },
        );
        assert!(r.peak_limited);
        assert!(db(true_peak(&b) as f64) <= -0.99);
    }

    #[test]
    fn true_peak_sees_between_samples() {
        // A tone at a quarter of the rate, phased so samples miss the crest.
        let n = 4800;
        let b = AudioBuffer {
            rate: 48_000,
            channels: vec![(0..n)
                .map(|i| {
                    (std::f64::consts::FRAC_PI_2 * i as f64 + std::f64::consts::FRAC_PI_4).sin()
                        as f32
                })
                .collect()],
        };
        let sample_peak = b.channels[0].iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(sample_peak < 0.72);
        assert!(true_peak(&b) > 0.95);
    }

    #[test]
    fn stems_are_named_session_number_track() {
        assert_eq!(
            stem_file_name("My Show", 1, "Host", Container::Wav),
            "My Show - 01 Host.wav"
        );
        assert_eq!(
            stem_file_name("Ep: 4?", 12, "Guest/2", Container::Flac),
            "Ep_ 4_ - 12 Guest_2.flac"
        );
        assert_eq!(
            stem_file_name("", 3, " ", Container::Wav),
            "Untitled - 03 Untitled.wav"
        );
    }

    #[test]
    fn container_from_typed_name() {
        assert_eq!(
            Container::from_path(Path::new("a.FLAC")),
            Some(Container::Flac)
        );
        assert_eq!(
            Container::from_path(Path::new("a.wav")),
            Some(Container::Wav)
        );
        assert_eq!(
            Container::from_path(Path::new("a.MP3")),
            Some(Container::Mp3)
        );
        assert_eq!(Container::from_path(Path::new("a.ogg")), None);
    }

    #[test]
    fn size_estimate() {
        let o = Options {
            format: SampleFormat::I16,
            ..Default::default()
        };
        assert_eq!(estimate_bytes(&o, 44_100, 2), 176_500);
        let f = Options {
            container: Container::Flac,
            ..o
        };
        assert!(estimate_bytes(&f, 44_100, 2) < 176_400);
        // MP3 goes by the bitrate: a minute at 320 kbps is 2.4 MB.
        let m = Options {
            container: Container::Mp3,
            ..o
        };
        let b = estimate_bytes_at(&m, 60 * 44_100, 44_100, 2);
        assert!((2_400_000..2_410_000).contains(&b), "{b}");
    }
}
