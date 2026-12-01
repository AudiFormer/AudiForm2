// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) The Audiform2 contributors.

//! Who a plug-in is ([`Info`]) and its parameters ([`Param`]).

/// An effect or an instrument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Audio in, audio out, processed in place.
    Effect,
    /// Notes in, audio out (the buffers start silent).
    Instrument,
}

/// The channels a plug-in works on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Whatever the host gives (AudiForm 2 gives two: left and right).
    Any,
    /// One channel. In a stereo chain AudiForm 2 mixes left and right to
    /// one, runs the plug-in, and plays its output on both sides.
    Mono,
    /// Left and right.
    Stereo,
}

/// Who the plug-in is, as menus and saved sessions know it.
///
/// ```
/// use af2_plugin::Info;
/// const INFO: Info = Info::new("com.example.drive", "Drive")
///     .vendor("Example")
///     .version("1.0.0")
///     .category("Distortion");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    /// Stable and unique, reverse-domain style. Sessions save it: never
    /// change it once a plug-in is in use.
    pub id: &'static str,
    pub name: &'static str,
    pub vendor: &'static str,
    pub version: &'static str,
    /// Where menus file it: "Distortion", "Delay", "EQ", "Synth"...
    pub category: &'static str,
    pub kind: Kind,
    pub layout: Layout,
    /// An instrument that takes the sustain pedal (controller 64) itself.
    /// When false, the host holds notes while the pedal is down and the
    /// plug-in never sees controller 64.
    pub takes_pedal: bool,
    /// The plug-in draws its own panel ([`crate::Plugin::editor`]).
    pub has_editor: bool,
    /// The third-party plug-ins this one stands in for (see
    /// [`Info::stands_in_for`]).
    pub stands_in: &'static [StandIn],
}

impl Info {
    /// An effect working on any number of channels; set the rest with
    /// the builder functions.
    pub const fn new(id: &'static str, name: &'static str) -> Info {
        Info {
            id,
            name,
            vendor: "",
            version: "",
            category: "",
            kind: Kind::Effect,
            layout: Layout::Any,
            takes_pedal: false,
            has_editor: false,
            stands_in: &[],
        }
    }

    pub const fn vendor(mut self, vendor: &'static str) -> Info {
        self.vendor = vendor;
        self
    }

    pub const fn version(mut self, version: &'static str) -> Info {
        self.version = version;
        self
    }

    pub const fn category(mut self, category: &'static str) -> Info {
        self.category = category;
        self
    }

    /// An instrument instead of an effect.
    pub const fn instrument(mut self) -> Info {
        self.kind = Kind::Instrument;
        self
    }

    pub const fn layout(mut self, layout: Layout) -> Info {
        self.layout = layout;
        self
    }

    pub const fn takes_pedal(mut self) -> Info {
        self.takes_pedal = true;
        self
    }

    /// The plug-in draws its own panel: implement
    /// [`crate::Plugin::editor`]. The host keeps its generic panel one
    /// click away (Generic Controls).
    pub const fn editor(mut self) -> Info {
        self.has_editor = true;
        self
    }

    /// The plug-in is a native stand-in for these third-party plug-ins
    /// (VST3, VST2 or CLAP): wherever a session, a preset or the user asks
    /// for one of them, AudiForm 2 loads this plug-in instead (unless the
    /// user turned that off), and keeps the original's settings so saving
    /// to another program's format writes the original back. Implement
    /// [`crate::Plugin::import_foreign`] to carry the original's settings
    /// over.
    ///
    /// ```
    /// use af2_plugin::{Info, StandIn};
    /// const INFO: Info = Info::new("com.example.plate", "Plate")
    ///     .vendor("Example")
    ///     .stands_in_for(&[
    ///         StandIn::id("vst3:0123456789ABCDEF0123456789ABCDEF")
    ///             .named("Old Plate", "Some Maker"),
    ///         StandIn::id("clap:com.somemaker.oldplate"),
    ///     ]);
    /// ```
    pub const fn stands_in_for(mut self, list: &'static [StandIn]) -> Info {
        self.stands_in = list;
        self
    }
}

/// One third-party plug-in a native plug-in stands in for
/// ([`Info::stands_in_for`]).
///
/// It is matched by id when one is given, and by name and maker when the
/// id is empty or the session does not have the original's id (a name
/// match is case-blind; an empty maker, or a session that does not say
/// who made the plug-in, matches any maker).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StandIn {
    /// `vst3:<32 hex digits>`: a VST3 class id (either byte order).
    /// `vst2:<four characters>` or `vst2:<8 hex digits>`: a VST 2 plug-in's
    /// unique id. `clap:<plug-in id>`: a CLAP plug-in's id. Or "".
    pub id: &'static str,
    /// The original's name, as its maker spells it.
    pub name: &'static str,
    /// The original's maker.
    pub vendor: &'static str,
}

impl StandIn {
    /// The original by id (see [`StandIn::id`](StandIn#structfield.id)).
    pub const fn id(id: &'static str) -> StandIn {
        StandIn {
            id,
            name: "",
            vendor: "",
        }
    }

    /// The original by name and maker alone.
    pub const fn name(name: &'static str, vendor: &'static str) -> StandIn {
        StandIn {
            id: "",
            name,
            vendor,
        }
    }

    /// Also matched by name and maker (when the id is unknown).
    pub const fn named(mut self, name: &'static str, vendor: &'static str) -> StandIn {
        self.name = name;
        self.vendor = vendor;
        self
    }
}

/// One parameter: what the host shows, saves and automates.
///
/// The host keeps every parameter's value, saves it with the session and
/// sends changes to [`crate::Plugin::process`] as timed events, in the
/// parameter's own units (`min..=max`).
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    /// Stable: sessions and automation lanes name parameters by id.
    pub id: u32,
    pub name: String,
    /// The section it sits in on the device panel ("" for none).
    pub group: String,
    pub unit: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    /// 0: continuous; otherwise the number of steps from `min` to `max`.
    pub steps: u32,
    /// Labels for each position of a stepped parameter.
    pub choices: Vec<String>,
    /// The range maps logarithmically (for frequencies; needs `min > 0`).
    pub log: bool,
    /// Not shown on the device panel.
    pub hidden: bool,
}

impl Param {
    /// A continuous parameter from `min` to `max`.
    pub fn new(id: u32, name: &str, min: f32, max: f32, default: f32) -> Param {
        Param {
            id,
            name: name.to_string(),
            group: String::new(),
            unit: String::new(),
            min,
            max,
            default: default.clamp(min.min(max), max.max(min)),
            steps: 0,
            choices: Vec::new(),
            log: false,
            hidden: false,
        }
    }

    /// A list of choices; the value is the index (0, 1, 2...).
    pub fn choice(id: u32, name: &str, choices: &[&str], default: usize) -> Param {
        let n = choices.len().max(1);
        let mut p = Param::new(id, name, 0.0, (n - 1) as f32, default.min(n - 1) as f32);
        p.steps = (n - 1) as u32;
        p.choices = choices.iter().map(|c| c.to_string()).collect();
        p
    }

    /// An on/off switch: 0 or 1.
    pub fn toggle(id: u32, name: &str, on: bool) -> Param {
        let mut p = Param::new(id, name, 0.0, 1.0, if on { 1.0 } else { 0.0 });
        p.steps = 1;
        p
    }

    /// Whole numbers from `min` to `max`.
    pub fn int(id: u32, name: &str, min: i32, max: i32, default: i32) -> Param {
        let mut p = Param::new(id, name, min as f32, max as f32, default as f32);
        p.steps = (max - min).unsigned_abs();
        p
    }

    pub fn unit(mut self, unit: &str) -> Param {
        self.unit = unit.to_string();
        self
    }

    pub fn group(mut self, group: &str) -> Param {
        self.group = group.to_string();
        self
    }

    /// Logarithmic travel (frequencies, times). Ignored unless `min > 0`.
    pub fn log(mut self) -> Param {
        self.log = true;
        self
    }

    pub fn steps(mut self, steps: u32) -> Param {
        self.steps = steps;
        self
    }

    pub fn hidden(mut self) -> Param {
        self.hidden = true;
        self
    }

    fn is_log(&self) -> bool {
        self.log && self.min > 0.0 && self.max > self.min
    }

    /// `value` (own units) as 0..1 along the control's travel.
    pub fn normalize(&self, value: f32) -> f64 {
        let (lo, hi) = (self.min as f64, self.max as f64);
        if hi == lo {
            return 0.0;
        }
        let v = (value as f64).clamp(lo.min(hi), hi.max(lo));
        let n = if self.is_log() {
            (v / lo).ln() / (hi / lo).ln()
        } else {
            (v - lo) / (hi - lo)
        };
        n.clamp(0.0, 1.0)
    }

    /// The value (own units) at `n` (0..1) along the travel, on a step for
    /// a stepped parameter.
    pub fn plain(&self, n: f64) -> f32 {
        let mut n = if n.is_finite() { n.clamp(0.0, 1.0) } else { 0.0 };
        if self.steps > 0 {
            let s = self.steps as f64;
            n = (n * s).round() / s;
        }
        let (lo, hi) = (self.min as f64, self.max as f64);
        let v = if self.is_log() {
            lo * (hi / lo).powf(n)
        } else {
            lo + (hi - lo) * n
        };
        v as f32
    }

    /// The default as 0..1.
    pub fn default_normalized(&self) -> f64 {
        self.normalize(self.default)
    }

    /// The host's wording of a value when the plug-in gives none: the
    /// choice's label, On or Off, or the number with its unit.
    pub fn text(&self, value: f32) -> String {
        if !self.choices.is_empty() {
            let k = (value - self.min).round().max(0.0) as usize;
            if let Some(c) = self.choices.get(k.min(self.choices.len() - 1)) {
                return c.clone();
            }
        }
        if self.steps == 1 && self.min == 0.0 && self.max == 1.0 {
            return if value >= 0.5 { "On" } else { "Off" }.to_string();
        }
        let unit = self.unit.trim();
        if unit.eq_ignore_ascii_case("hz") && value.abs() >= 1000.0 {
            return format!("{} kHz", number(value / 1000.0, false));
        }
        let n = number(value, self.steps > 0 && self.min.fract() == 0.0);
        if unit.is_empty() {
            n
        } else if unit == "%" {
            format!("{n}%")
        } else {
            format!("{n} {unit}")
        }
    }
}

/// A number with as many decimals as reads well.
fn number(v: f32, whole: bool) -> String {
    if whole {
        return format!("{}", v.round() as i64);
    }
    let a = v.abs();
    let s = if a >= 100.0 {
        format!("{v:.0}")
    } else if a >= 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.2}")
    };
    // "-0.00" reads as "0.00".
    if s.starts_with('-') && s[1..].chars().all(|c| c == '0' || c == '.') {
        s[1..].to_string()
    } else {
        s
    }
}

/// How long a plug-in's sound rings on after its input stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tail {
    /// This many samples (0: it stops with its input).
    Samples(u32),
    /// Never by itself (an oscillator, an infinite reverb).
    Infinite,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_map_both_ways() {
        let p = Param::new(1, "Cutoff", 20.0, 20_000.0, 1000.0).log().unit("Hz");
        assert!((p.plain(p.normalize(440.0)) - 440.0).abs() < 0.01);
        assert!((p.plain(0.5) - 632.455).abs() < 0.01, "{}", p.plain(0.5));
        assert_eq!(p.text(440.0), "440 Hz");
        assert_eq!(p.text(1500.0), "1.50 kHz");
        let w = Param::choice(2, "Wave", &["Sine", "Saw", "Square"], 1);
        assert_eq!(w.default, 1.0);
        assert_eq!(w.steps, 2);
        assert_eq!(w.plain(0.74), 1.0);
        assert_eq!(w.plain(0.76), 2.0);
        assert_eq!(w.text(2.0), "Square");
        assert_eq!(w.normalize(1.0), 0.5);
        let t = Param::toggle(3, "On", true);
        assert_eq!(t.text(1.0), "On");
        assert_eq!(t.text(0.0), "Off");
        let g = Param::new(4, "Gain", -24.0, 24.0, 0.0).unit("dB");
        assert_eq!(g.text(-0.001), "0.00 dB");
        assert_eq!(g.text(6.0), "6.00 dB");
        let mix = Param::new(5, "Mix", 0.0, 100.0, 100.0).unit("%");
        assert_eq!(mix.text(50.0), "50.0%");
        assert_eq!(Param::int(6, "Voices", 1, 16, 8).text(8.0), "8");
        // Out of range and NaN land inside.
        assert_eq!(g.plain(f64::NAN), -24.0);
        assert_eq!(g.normalize(99.0), 1.0);
    }
}
