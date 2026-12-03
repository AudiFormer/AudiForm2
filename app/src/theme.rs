// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Themes. Every colour, gradient, corner radius and glow the app draws
//! comes from a [`Theme`]. Themes are plain JSON (`.af2theme`) so anyone
//! can make one: put it in `<data>/Audiform2/themes/` and pick it from
//! View > Theme. View > Theme > Save Current Theme As writes the active
//! theme out as a starting point.

use egui::{Color32, Rounding, Stroke, Visuals};
use serde::{Deserialize, Serialize};

pub type Rgb = [u8; 3];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Theme {
    pub name: String,
    pub author: String,
    /// Base egui widgets on the dark (true) or light (false) defaults.
    pub dark: bool,
    pub background: Rgb,
    pub panel: Rgb,
    pub panel_raised: Rgb,
    pub border: Rgb,
    pub text: Rgb,
    pub text_dim: Rgb,
    pub accent: Rgb,
    pub accent_alt: Rgb,
    /// Waveform fill, top of the channel to the centre line.
    pub wave_peak: Rgb,
    pub wave_centre: Rgb,
    pub wave_background: Rgb,
    pub grid: Rgb,
    pub selection: Rgb,
    /// 0..255 opacity of the selection wash.
    pub selection_alpha: u8,
    pub playhead: Rgb,
    pub marker: Rgb,
    /// Spectrogram colour stops, quiet to loud.
    pub spectrum: Vec<Rgb>,
    pub meter_low: Rgb,
    pub meter_mid: Rgb,
    pub meter_high: Rgb,
    /// Colours handed to new tracks in turn.
    pub track_colors: Vec<Rgb>,
    pub rounding: f32,
    /// 0 = off; 1 = a soft halo around waveforms, playhead and play button.
    pub glow: f32,
    pub font_scale: f32,
    /// Phase Wheel dot colours, quiet low notes to high notes (None: the
    /// built-in red to magenta).
    pub phase_low: Option<Rgb>,
    pub phase_high: Option<Rgb>,
    /// Draw the Phase Wheel coarse and blown up, like a low-resolution screen.
    pub pixel: bool,
    /// The backdrop behind the glass panels, top and bottom of the window.
    pub backdrop_top: Rgb,
    pub backdrop_bottom: Rgb,
    /// "perspective", "hex", "dots", "lines" or "none".
    pub grid_style: String,
    /// The grid's light colour and strength (0 = off, 1 = normal).
    pub grid_glow: Rgb,
    pub grid_strength: f32,
    /// How opaque the panels' glass is (0 clear, 1 solid).
    pub glass: f32,
    /// How far the panels' top-right and bottom-left corners are cut (px).
    pub chamfer: f32,
    /// HUD corner brackets on every panel.
    pub brackets: bool,
    /// CRT scan lines over everything (0 = off).
    pub scanlines: f32,
    /// Animation speed (0 = nothing moves on its own).
    pub motion: f32,
    /// How strongly the chrome reacts to the music (0 = not at all).
    pub reactive: f32,
    /// Play the boot sequence when the app starts.
    pub intro: bool,
    /// A built-in picture behind everything (see `pictures.rs`), or empty.
    pub picture: String,
    /// Tile the picture at this many points wide; 0 fills the window.
    pub picture_tile: f32,
    /// How much of the backdrop gradient lies over the picture (0..1).
    pub picture_veil: f32,
    /// How dark the window's edges fall away (0..1).
    pub vignette: f32,
    /// Moving caustic light over the backdrop picture, as if seen through
    /// shallow water (0 = off; see `caustics.rs`).
    #[serde(skip_serializing_if = "is_zero")]
    pub caustics: f32,
    /// Wind in the backdrop picture: it sways and flutters, as branches
    /// in a breeze, in gusts (0 = still; about 0.5 is a breeze, 1 a wind).
    #[serde(skip_serializing_if = "is_zero")]
    pub wind: f32,
    /// A neon sign title (`title_picture`) that hums, and now and then
    /// stutters a letter dark, as old signs do (0 = steady; 1 = an old
    /// sign after closing; see `mall_life.rs`).
    #[serde(skip_serializing_if = "is_zero")]
    pub neon_life: f32,
    /// Pastel shapes (squiggles, triangles, rings, dots) drifting over the
    /// editor's backdrop art (0 = none; 1 = a full scatter).
    #[serde(skip_serializing_if = "is_zero")]
    pub confetti: f32,
    /// Light from a fountain playing on the glazed tiles (0 = none).
    #[serde(skip_serializing_if = "is_zero")]
    pub fountain: f32,
    /// A theme that follows the clock: the name of the theme it turns into
    /// after dusk (it blends over an hour and a half at dusk and dawn).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub live: String,
    /// How far into the `live` theme's night it is now (0 = day, 1 =
    /// night). Worked out each frame; never saved.
    #[serde(skip)]
    pub live_mix: f32,
    /// This is a live theme as blended for now (not as chosen).
    #[serde(skip)]
    pub live_blended: bool,
    /// Width of the `columns` down the window's edges, points (0: 26).
    #[serde(skip_serializing_if = "is_zero")]
    pub column_width: f32,
    /// Height of the band under the menu bar, points (0: 14).
    #[serde(skip_serializing_if = "is_zero")]
    pub band_height: f32,
    /// The menu, tool and status bars run the window's full width, the
    /// `columns` only between them (off: the columns run the full height).
    #[serde(skip_serializing_if = "is_false")]
    pub bars_full_width: bool,
    /// Listed only while in use; opened by its phrase.
    pub hidden: bool,
    /// SHA-256 (hex) of the lowercase phrase that opens a hidden theme.
    pub unlock: String,
    /// Columns at the window's edges and the Greek key band: the picture
    /// set's prefix (`mall-day`, `mall-night`), or empty for none.
    pub columns: String,
    /// A middle stop for the backdrop gradient.
    pub backdrop_mid: Option<Rgb>,
    /// The theme's own title in the menu bar: text, or a picture.
    pub title_text: String,
    pub title_color: Option<Rgb>,
    pub title_picture: String,
    /// A neon halo on the title, status line and active tab.
    pub neon: Option<Rgb>,
    /// The theme's line at the right of the status bar.
    pub status_text: String,
    pub status_color: Option<Rgb>,
    /// A picture under the menu, tool and status bars and the tab strips.
    pub bar_picture: String,
    /// Bevelled panels and buttons: light edge, dark edge, hard shadow.
    pub bevel: Option<[Rgb; 3]>,
    /// The checkerboard strip over the menu bar: its two colours.
    pub checker: Option<[Rgb; 2]>,
    /// Behind the Greek key band.
    pub meander_bg: Option<Rgb>,
    /// A picture faint behind the editor's lanes, top right.
    pub lane_art: String,
    /// The active tab's text.
    pub tab_active: Option<Rgb>,
    /// The time display's face and digits.
    pub clock: Option<[Rgb; 2]>,
    /// A transport button that is on.
    pub button_on: Option<Rgb>,
    /// The Waveform editor shows a selection inverted, as editors of the
    /// mid-1990s did (the lane's colours turned over), not as a wash.
    #[serde(skip_serializing_if = "is_false")]
    pub invert_selection: bool,
    /// Columns and tiles as real marble and glazed ceramic, rather than
    /// the flat drawings.
    pub realistic: bool,
    /// The theme's own splash screen (`mall-day`, `mall-night`,
    /// `undercurrent`), or empty for the standard boot sequence.
    pub splash: String,
    /// The theme's own mouse pointers (see `pointers.rs`): `glass`,
    /// `phosphor`, `mall`, or empty for the system's.
    pub pointers: String,
    /// How the chrome is drawn: empty for AudiForm 2's glass, or `win95`
    /// for flat grey windows with bevelled edges, captions and tabs (see
    /// `retro.rs`).
    pub chrome: String,
    /// The font a theme uses for its text: `ms-sans-serif` (Windows' own
    /// Microsoft Sans Serif, read from the system), or empty for the
    /// standard one.
    pub font: String,
    /// The theme's own window icon (see `app_icon.rs`): `pastel`,
    /// `pastel-night`, `undercurrent`, or empty for the AudiForm 2 icon in
    /// the theme's colours.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// The theme's start-up jingle, played with its splash or boot
    /// sequence (see `jingles.rs`): a built-in one (`zero-point`,
    /// `mall-day`...), or a theme file's own sound by its file name
    /// (`"x.flac"`, `.wav`, `.ogg`, `.mp3`, in its `assets` or beside it),
    /// or empty for none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub jingle: String,
    /// The colours a track's Mute, Solo and Record keys fill with when on
    /// (None: the meter's middle colour, the accent and the second accent).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_keys: Option<[Rgb; 3]>,
    /// Draw the Mute, Solo and Record keys as little pictures (a struck-out
    /// speaker, headphones, a dot) instead of their letters M, S and R.
    #[serde(skip_serializing_if = "is_false")]
    pub key_symbols: bool,
}

fn is_false(x: &bool) -> bool {
    !*x
}

fn is_zero(x: &f32) -> bool {
    *x == 0.0
}

pub fn c(rgb: Rgb) -> Color32 {
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

pub fn ca(rgb: Rgb, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], a)
}

pub fn lerp(a: Rgb, b: Rgb, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2]))
}

/// `c` as an [`Rgb`] (alpha dropped).
pub fn rgb(c: Color32) -> Rgb {
    [c.r(), c.g(), c.b()]
}

/// What `ground` looks like with `c` painted over it, as the renderer
/// blends (premultiplied "over" in gamma space). Note that egui
/// premultiplies an unmultiplied colour in linear light, so a wash such as
/// `ca(accent, 90)` lands brighter than a plain mix of the two would.
pub fn over(ground: Rgb, c: Color32) -> Rgb {
    let keep = 1.0 - f32::from(c.a()) / 255.0;
    let pm = [c.r(), c.g(), c.b()];
    let mut out = [0u8; 3];
    for k in 0..3 {
        out[k] = (f32::from(pm[k]) + f32::from(ground[k]) * keep)
            .round()
            .min(255.0) as u8;
    }
    out
}

/// The contrast normal text wants against its ground (WCAG AA).
pub const READ_TEXT: f32 = 4.5;
/// The contrast small labels and large text want against their ground.
pub const READ_LABEL: f32 = 3.0;

/// The first of `picks` (the theme's own colours, the one it draws with
/// first) that reads at least `min`:1 on every one of `grounds` (the
/// colours the words may land on). When none does, the one that reads
/// best, taken toward white or black (whichever has more room against the
/// grounds), keeping its hue, until it does or goes all the way.
///
/// Cheap but not free (a few powf per pick): call it once per frame or
/// per item, never per pixel.
pub fn readable(grounds: &[Rgb], picks: &[Rgb], min: f32) -> Rgb {
    use crate::mall_life::contrast;
    let worst = |p: Rgb| {
        grounds
            .iter()
            .map(|&g| contrast(p, g))
            .fold(f32::INFINITY, f32::min)
    };
    let mut best = (picks.first().copied().unwrap_or([0, 0, 0]), -1.0f32);
    for &p in picks {
        let w = worst(p);
        if w >= min {
            return p;
        }
        if w > best.1 {
            best = (p, w);
        }
    }
    let base = best.0;
    let away = if worst([255; 3]) >= worst([0; 3]) {
        [255; 3]
    } else {
        [0; 3]
    };
    let mut out = base;
    for k in 1..=10 {
        out = rgb(lerp(base, away, k as f32 / 10.0));
        if worst(out) >= min {
            break;
        }
    }
    out
}

impl Default for Theme {
    fn default() -> Self {
        Theme::zero_point()
    }
}

impl Theme {
    /// The default: a holographic instrument panel. Glass over a moving
    /// perspective grid, ice-cyan light with hot magenta, laser playhead.
    pub fn zero_point() -> Theme {
        Theme {
            name: "Zero Point".into(),
            author: "AudiForm 2".into(),
            dark: true,
            background: [3, 4, 10],
            panel: [8, 11, 24],
            panel_raised: [17, 22, 44],
            border: [34, 50, 88],
            text: [214, 232, 255],
            text_dim: [112, 132, 178],
            accent: [0, 234, 255],
            accent_alt: [255, 46, 166],
            wave_peak: [126, 66, 255],
            wave_centre: [0, 240, 255],
            wave_background: [3, 5, 12],
            grid: [18, 28, 54],
            selection: [0, 234, 255],
            selection_alpha: 34,
            playhead: [255, 46, 166],
            marker: [255, 196, 0],
            spectrum: vec![
                [3, 5, 12],
                [14, 10, 60],
                [70, 20, 160],
                [200, 30, 190],
                [255, 90, 120],
                [255, 200, 110],
                [255, 255, 255],
            ],
            meter_low: [0, 234, 200],
            meter_mid: [255, 210, 60],
            meter_high: [255, 46, 110],
            track_colors: vec![
                [0, 234, 255],
                [255, 46, 166],
                [126, 66, 255],
                [60, 255, 170],
                [255, 170, 40],
                [70, 140, 255],
                [255, 80, 80],
                [210, 255, 70],
            ],
            rounding: 2.0,
            glow: 1.2,
            font_scale: 1.0,
            phase_low: None,
            phase_high: None,
            pixel: false,
            backdrop_top: [5, 8, 24],
            backdrop_bottom: [1, 1, 5],
            grid_style: "perspective".into(),
            grid_glow: [40, 120, 255],
            grid_strength: 1.4,
            glass: 0.7,
            chamfer: 9.0,
            brackets: true,
            scanlines: 0.05,
            motion: 1.0,
            reactive: 0.8,
            intro: true,
            picture: String::new(),
            picture_tile: 0.0,
            picture_veil: 0.0,
            vignette: 1.0,
            caustics: 0.0,
            wind: 0.0,
            neon_life: 0.0,
            confetti: 0.0,
            fountain: 0.0,
            live: String::new(),
            live_mix: 0.0,
            live_blended: false,
            column_width: 0.0,
            band_height: 0.0,
            bars_full_width: false,
            hidden: false,
            unlock: String::new(),
            columns: String::new(),
            backdrop_mid: None,
            title_text: String::new(),
            title_color: None,
            title_picture: String::new(),
            neon: None,
            status_text: String::new(),
            status_color: None,
            bar_picture: String::new(),
            bevel: None,
            checker: None,
            meander_bg: None,
            lane_art: String::new(),
            tab_active: None,
            clock: None,
            button_on: None,
            invert_selection: false,
            realistic: true,
            splash: String::new(),
            pointers: String::new(),
            chrome: String::new(),
            font: String::new(),
            icon: String::new(),
            jingle: "zero-point".into(),
            track_keys: None,
            key_symbols: false,
        }
    }

    /// Amber military HUD over a hex mesh.
    pub fn solar_flare() -> Theme {
        Theme {
            name: "Solar Flare".into(),
            jingle: "solar-flare".into(),
            icon: "solar".into(),
            background: [8, 4, 2],
            panel: [16, 9, 4],
            panel_raised: [32, 18, 8],
            border: [80, 44, 16],
            text: [255, 228, 196],
            text_dim: [170, 120, 80],
            accent: [255, 158, 24],
            accent_alt: [255, 60, 40],
            wave_peak: [255, 60, 40],
            wave_centre: [255, 190, 60],
            wave_background: [6, 3, 1],
            grid: [40, 22, 8],
            selection: [255, 158, 24],
            playhead: [255, 230, 120],
            marker: [255, 80, 60],
            spectrum: vec![
                [6, 3, 1],
                [50, 10, 4],
                [150, 40, 10],
                [255, 110, 20],
                [255, 200, 90],
                [255, 250, 230],
            ],
            meter_low: [255, 170, 40],
            backdrop_top: [18, 8, 2],
            backdrop_bottom: [3, 1, 0],
            grid_style: "hex".into(),
            grid_glow: [255, 120, 30],
            chamfer: 12.0,
            ..Theme::zero_point()
        }
    }
    /// The default: near-black blue, electric cyan into violet, magenta accents.
    pub fn neon_abyss() -> Theme {
        Theme {
            name: "Neon Abyss".into(),
            jingle: "neon-abyss".into(),
            icon: "abyss".into(),
            author: "AudiForm 2".into(),
            dark: true,
            background: [7, 8, 14],
            panel: [13, 15, 25],
            panel_raised: [21, 24, 39],
            border: [36, 40, 66],
            text: [220, 228, 255],
            text_dim: [120, 130, 170],
            accent: [56, 240, 255],
            accent_alt: [255, 56, 172],
            wave_peak: [140, 92, 255],
            wave_centre: [56, 240, 255],
            wave_background: [5, 6, 11],
            grid: [24, 28, 46],
            selection: [56, 240, 255],
            selection_alpha: 38,
            playhead: [255, 56, 172],
            marker: [255, 200, 60],
            spectrum: vec![
                [5, 6, 11],
                [30, 10, 70],
                [100, 20, 160],
                [220, 40, 160],
                [255, 120, 80],
                [255, 230, 120],
                [255, 255, 255],
            ],
            meter_low: [56, 240, 200],
            meter_mid: [255, 220, 60],
            meter_high: [255, 56, 100],
            track_colors: vec![
                [56, 240, 255],
                [255, 56, 172],
                [140, 92, 255],
                [80, 255, 160],
                [255, 170, 50],
                [90, 150, 255],
                [255, 90, 90],
                [220, 255, 80],
            ],
            rounding: 6.0,
            glow: 1.0,
            font_scale: 1.0,
            phase_low: None,
            phase_high: None,
            pixel: false,
            backdrop_top: [7, 8, 14],
            backdrop_bottom: [7, 8, 14],
            grid_style: "dots".into(),
            grid_glow: [56, 240, 255],
            grid_strength: 0.6,
            glass: 1.0,
            chamfer: 0.0,
            brackets: false,
            scanlines: 0.0,
            motion: 0.6,
            reactive: 0.5,
            intro: true,
            ..Theme::zero_point()
        }
    }

    pub fn synth_sunset() -> Theme {
        Theme {
            name: "Synth Sunset".into(),
            jingle: "synth-sunset".into(),
            icon: "sunset".into(),
            background: [18, 8, 28],
            panel: [28, 12, 40],
            panel_raised: [42, 18, 58],
            border: [70, 30, 90],
            text: [255, 225, 240],
            text_dim: [180, 130, 170],
            accent: [255, 120, 60],
            accent_alt: [255, 40, 140],
            wave_peak: [255, 40, 140],
            wave_centre: [255, 190, 70],
            wave_background: [14, 6, 22],
            grid: [44, 20, 60],
            selection: [255, 160, 60],
            playhead: [80, 230, 255],
            spectrum: vec![
                [14, 6, 22],
                [60, 10, 80],
                [180, 20, 120],
                [255, 90, 60],
                [255, 200, 80],
                [255, 250, 220],
            ],
            backdrop_top: [40, 8, 50],
            backdrop_bottom: [10, 2, 18],
            grid_style: "perspective".into(),
            grid_glow: [255, 60, 170],
            glass: 0.8,
            chamfer: 10.0,
            ..Theme::zero_point()
        }
    }

    pub fn builtins() -> Vec<Theme> {
        vec![
            Theme::zero_point(),
            Theme::solar_flare(),
            Theme::neon_abyss(),
            Theme::synth_sunset(),
        ]
        .into_iter()
        .chain(Theme::classics())
        .chain([Theme::system_placeholder()])
        .collect()
    }

    /// The colour a track's Mute key fills with when on.
    pub fn mute_key(&self) -> Rgb {
        self.track_keys.map_or(self.meter_mid, |k| k[0])
    }
    /// The colour a track's Solo key fills with when on.
    pub fn solo_key(&self) -> Rgb {
        self.track_keys.map_or(self.accent, |k| k[1])
    }
    /// The colour a track's Record (arm) key fills with when on.
    pub fn arm_key(&self) -> Rgb {
        self.track_keys.map_or(self.accent_alt, |k| k[2])
    }

    pub fn meter_color(&self, db: f32) -> Color32 {
        if db > -3.0 {
            c(self.meter_high)
        } else if db > -12.0 {
            lerp(self.meter_low, self.meter_mid, (db + 12.0) / 9.0)
        } else {
            c(self.meter_low)
        }
    }

    /// Words on a button filled with the accent (Apply): the theme's
    /// background where it reads there, else its text, else its panel.
    pub fn on_accent(&self) -> Color32 {
        c(readable(
            &[self.accent],
            &[self.background, self.text, self.panel],
            READ_TEXT,
        ))
    }

    /// Words on a picked button or tab (on egui's selection wash over the
    /// panel): the accent where it reads there, else the theme's text,
    /// else its background (dark words on a bright accent).
    pub fn picked_words(&self) -> Rgb {
        readable(
            &[over(self.panel, ca(self.accent, 90))],
            &[self.accent, self.text, self.background],
            READ_TEXT,
        )
    }

    /// A tab's or picked button's words, coloured to read on the selection
    /// wash when `on` (the theme's text colour overrides egui's own picked
    /// colour, so a `selectable_label` needs this to show it).
    pub fn tab_text(&self, on: bool, text: impl Into<String>) -> egui::RichText {
        let t = egui::RichText::new(text);
        if on {
            t.color(c(self.picked_words()))
        } else {
            t
        }
    }

    pub fn apply(&self, ctx: &egui::Context) {
        // egui keeps a light and a dark style and by default follows the
        // system's setting; the visuals below go into whichever is current.
        // Pin it to this theme's own, or a light Windows shows egui's plain
        // light style (white boxes, white text) under a dark theme.
        ctx.set_theme(if self.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let font = crate::skin::font_for(&self.font);
        let font = font.as_str();
        crate::skin::install_fonts(ctx, font);
        if crate::retro::on(self) {
            ctx.set_visuals(crate::retro::visuals(self));
            let mut style = (*ctx.style()).clone();
            style.spacing.item_spacing = egui::vec2(6.0, 4.0);
            style.spacing.button_padding = egui::vec2(8.0, 3.0);
            style.spacing.scroll = crate::retro::scroll_style();
            style.spacing.slider_rail_height = 4.0;
            style.spacing.interact_size.y = 20.0;
            style.text_styles = crate::skin::text_sizes(font, self.font_scale);
            ctx.set_style(style);
            return;
        }
        let mut v = if self.dark {
            Visuals::dark()
        } else {
            Visuals::light()
        };
        let r = Rounding::same(self.rounding);
        v.override_text_color = Some(c(self.text));
        v.panel_fill = c(self.panel);
        v.window_fill = c(self.panel_raised);
        v.extreme_bg_color = c(self.wave_background);
        v.faint_bg_color = c(self.panel_raised);
        v.code_bg_color = c(self.panel_raised);
        v.hyperlink_color = c(self.accent);
        v.selection.bg_fill = ca(self.accent, 90);
        // A picked button's words: the accent where it reads on the picked
        // fill, else the theme's text, else its background (dark words on
        // a bright accent).
        let sel_text = self.picked_words();
        v.selection.stroke = Stroke::new(1.0_f32, c(sel_text));
        v.window_rounding = r;
        v.menu_rounding = r;
        v.window_stroke = Stroke::new(1.0_f32, c(self.border));
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = c(self.panel);
        w.noninteractive.weak_bg_fill = c(self.panel);
        w.noninteractive.bg_stroke = Stroke::new(1.0_f32, c(self.border));
        w.noninteractive.fg_stroke = Stroke::new(1.0_f32, c(self.text_dim));
        w.inactive.bg_fill = c(self.panel_raised);
        w.inactive.weak_bg_fill = c(self.panel_raised);
        w.inactive.bg_stroke = Stroke::new(1.0_f32, c(self.border));
        w.inactive.fg_stroke = Stroke::new(1.0_f32, c(self.text));
        w.hovered.bg_fill = lerp(self.panel_raised, self.accent, 0.18);
        w.hovered.weak_bg_fill = lerp(self.panel_raised, self.accent, 0.18);
        w.hovered.bg_stroke = Stroke::new(1.0_f32, c(self.accent));
        w.hovered.fg_stroke = Stroke::new(1.5_f32, c(self.text));
        w.active.bg_fill = lerp(self.panel_raised, self.accent, 0.35);
        w.active.weak_bg_fill = lerp(self.panel_raised, self.accent, 0.35);
        w.active.bg_stroke = Stroke::new(1.0_f32, c(self.accent));
        w.active.fg_stroke = Stroke::new(2.0_f32, c(self.text));
        w.open.bg_fill = lerp(self.panel_raised, self.accent, 0.25);
        w.open.weak_bg_fill = lerp(self.panel_raised, self.accent, 0.25);
        for s in [
            &mut w.noninteractive,
            &mut w.inactive,
            &mut w.hovered,
            &mut w.active,
            &mut w.open,
        ] {
            s.rounding = Rounding::same((self.rounding * 0.7).max(0.0));
        }
        if let Some([_, _, shadow]) = self.bevel {
            // Square menus and windows with a hard offset shadow.
            let hard = egui::epaint::Shadow {
                offset: egui::vec2(5.0, 5.0),
                blur: 0.0,
                spread: 0.0,
                color: ca(shadow, 90),
            };
            v.popup_shadow = hard;
            v.window_shadow = hard;
            v.window_stroke = Stroke::new(2.0_f32, c(shadow));
        }
        if crate::backlit::on(self) {
            crate::backlit::visuals(self, &mut v);
        }
        if crate::marker::on(self) {
            crate::marker::visuals(self, &mut v);
        }
        ctx.set_visuals(v);
        let mut style = (*ctx.style()).clone();
        style.spacing.item_spacing = egui::vec2(6.0, 4.0);
        style.spacing.button_padding = egui::vec2(7.0, 3.0);
        style.spacing.scroll = egui::Style::default().spacing.scroll;
        style.spacing.slider_rail_height = egui::Style::default().spacing.slider_rail_height;
        style.spacing.interact_size = egui::Style::default().spacing.interact_size;
        style.text_styles = crate::skin::text_sizes(font, self.font_scale);
        ctx.set_style(style);
    }

    /// Paints a soft halo behind a shape: concentric translucent strokes.
    pub fn glow_rect(&self, p: &egui::Painter, rect: egui::Rect, color: Rgb, strength: f32) {
        let g = self.glow * strength;
        if g <= 0.0 {
            return;
        }
        for i in 1..=4 {
            let a = (28.0 * g / i as f32) as u8;
            p.rect_stroke(
                rect.expand(i as f32 * 1.5),
                Rounding::same(self.rounding + i as f32),
                Stroke::new(1.5_f32, ca(color, a)),
            );
        }
    }
}

/// A user's own colours for a theme: the hue (0..360) of its main light,
/// its second light and its base tint. The theme keeps its own look
/// (brightness, contrast, glow); only the colours turn.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Hues {
    pub primary: f32,
    pub secondary: f32,
    pub surface: f32,
}

/// Hue (0..360), saturation and value of a colour.
pub fn to_hsv(c: Rgb) -> (f32, f32, f32) {
    let [r, g, b] = c.map(|x| x as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d <= 1e-6 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max <= 1e-6 { 0.0 } else { d / max };
    (h, s, max)
}

pub fn from_hsv(h: f32, s: f32, v: f32) -> Rgb {
    let h = h.rem_euclid(360.0) / 60.0;
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    [r, g, b].map(|k| ((k + m) * 255.0).round().clamp(0.0, 255.0) as u8)
}

fn turn(c: Rgb, by: f32) -> Rgb {
    let (h, s, v) = to_hsv(c);
    from_hsv(h + by, s, v)
}

impl Theme {
    /// The hues this theme has as made.
    pub fn hues(&self) -> Hues {
        Hues {
            primary: to_hsv(self.accent).0,
            secondary: to_hsv(self.accent_alt).0,
            surface: to_hsv(self.panel).0,
        }
    }

    /// This theme with its colours turned to `h`. The main light's family
    /// (accent, selection, the waveform's centre, the grid, quiet meters)
    /// follows `primary`; the second light's (playhead, the waveform's
    /// edge, loud meters) follows `secondary`; panels, borders, backdrop
    /// and text follow `surface`. Spectrogram and track colours are kept.
    pub fn with_hues(&self, h: &Hues) -> Theme {
        let base = self.hues();
        let (p, s, u) = (
            h.primary - base.primary,
            h.secondary - base.secondary,
            h.surface - base.surface,
        );
        let mut t = self.clone();
        for c in [
            &mut t.accent,
            &mut t.selection,
            &mut t.wave_centre,
            &mut t.grid_glow,
            &mut t.meter_low,
        ] {
            *c = turn(*c, p);
        }
        for c in [
            &mut t.accent_alt,
            &mut t.playhead,
            &mut t.wave_peak,
            &mut t.meter_high,
        ] {
            *c = turn(*c, s);
        }
        for c in [
            &mut t.background,
            &mut t.panel,
            &mut t.panel_raised,
            &mut t.border,
            &mut t.text,
            &mut t.text_dim,
            &mut t.wave_background,
            &mut t.grid,
            &mut t.backdrop_top,
            &mut t.backdrop_bottom,
        ] {
            *c = turn(*c, u);
        }
        t
    }
}

/// The System theme: the desktop's own colours (see `system_look.rs`).
/// Its colours are read when it is shown and whenever the desktop's
/// change.
pub const SYSTEM_NAME: &str = "System";
pub const SYSTEM_AUTHOR: &str = "Your desktop";

/// Whether `t` is the System theme. A user's own file that happens to be
/// called System (with another author) is not.
pub fn is_system(t: &Theme) -> bool {
    t.name == SYSTEM_NAME && t.author == SYSTEM_AUTHOR
}

/// `t` as shown: the System theme in the desktop's colours of the moment,
/// any other theme as it is.
pub fn resolve(t: Theme) -> Theme {
    if is_system(&t) {
        Theme::system()
    } else {
        t
    }
}

/// How the theme lists (View > Theme, Preferences) are laid out: the
/// first group has no heading. Membership goes by name, so a user's file
/// that replaces a built-in sits where the built-in did, and nothing is
/// added to `.af2theme` files.
const GROUPS: [(Option<&str>, &[&str]); 4] = [
    (None, &["Zero Point", "Studio Lite", SYSTEM_NAME]),
    (
        Some("Neon"),
        &["Solar Flare", "Neon Abyss", "Synth Sunset", "Prism"],
    ),
    (Some("Legacy"), &["Phosphor", "Grey Desktop '95", "Analog"]),
    (
        Some("Aesthetics"),
        &[
            "Mall Pastel '95 (モール・パステル '95)",
            "Mall Pastel '95 Live (モール・パステル '95 ライブ)",
            "Moonlight Aero",
            "Undercurrent",
        ],
    ),
];

/// `themes` in groups for listing: (heading, indices into `themes`).
/// Themes in no group (the user's own) come last, under "Your Themes".
/// Empty groups are left out.
pub fn grouped(themes: &[Theme]) -> Vec<(Option<&'static str>, Vec<usize>)> {
    let mut placed = vec![false; themes.len()];
    let mut out = Vec::new();
    for (head, names) in GROUPS {
        let mut idx = Vec::new();
        for n in names {
            if let Some(i) = themes.iter().position(|t| t.name == *n) {
                if !placed[i] {
                    placed[i] = true;
                    idx.push(i);
                }
            }
        }
        if !idx.is_empty() {
            out.push((head, idx));
        }
    }
    // Mall Pastel '95 Night is the Night phase of Mall Pastel '95 (and
    // what the Live theme turns into), not a list entry of its own.
    let night = Theme::mall_pastel_95_night().name;
    let rest: Vec<usize> = (0..themes.len())
        .filter(|&i| !placed[i] && themes[i].name != night)
        .collect();
    if !rest.is_empty() {
        out.push((Some("Your Themes"), rest));
    }
    out
}

/// Where the user's own `.af2theme` files live.
pub fn user_dir() -> std::path::PathBuf {
    crate::state::data_dir().join("themes")
}

/// Theme files from before 2.0.4 (`.af27theme`) renamed to `.af2theme`
/// (left as they are when a file of the new name is already there).
fn rename_old_themes(dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for p in rd.flatten().map(|e| e.path()) {
        if p.extension().is_some_and(|e| e == "af27theme") {
            let new = p.with_extension("af2theme");
            if !new.exists() {
                let _ = std::fs::rename(&p, &new);
            }
        }
    }
}

pub fn load_all(dir: &std::path::Path) -> Vec<Theme> {
    let mut list = Theme::builtins();
    rename_old_themes(dir);
    if let Ok(rd) = std::fs::read_dir(dir) {
        let mut paths: Vec<_> = rd
            .flatten()
            .map(|e| e.path())
            // Old files that could not be renamed still load.
            .filter(|p| {
                p.extension()
                    .is_some_and(|e| e == "af2theme" || e == "af27theme")
            })
            .collect();
        paths.sort();
        for p in paths {
            let text = std::fs::read_to_string(&p).ok();
            // Pictures carried inside the file (its "assets") are kept by name.
            if let Some(serde_json::Value::Object(o)) = text
                .as_deref()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
            {
                if let Some(serde_json::Value::Object(a)) = o.get("assets") {
                    crate::pictures::register_assets(a);
                }
            }
            if let Some(t) = text.and_then(|s| serde_json::from_str::<Theme>(&s).ok()) {
                list.retain(|x| x.name != t.name);
                list.push(t);
            }
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_theme_list_is_grouped_and_every_theme_listed_once() {
        let mut themes = Theme::builtins();
        themes.push(Theme {
            name: "My Own".into(),
            author: "me".into(),
            ..Theme::default()
        });
        let g = grouped(&themes);
        let names =
            |k: usize| -> Vec<&str> { g[k].1.iter().map(|&i| themes[i].name.as_str()).collect() };
        assert_eq!(g[0].0, None);
        assert_eq!(names(0), ["Zero Point", "Studio Lite", SYSTEM_NAME]);
        let heads: Vec<_> = g.iter().map(|x| x.0).collect();
        assert_eq!(
            heads,
            [
                None,
                Some("Neon"),
                Some("Legacy"),
                Some("Aesthetics"),
                Some("Your Themes")
            ]
        );
        assert_eq!(names(4), ["My Own"]);
        // Every built-in has a group (none falls into "Your Themes"), but
        // Mall Pastel '95 Night, which is a phase of Mall Pastel '95.
        let night = Theme::mall_pastel_95_night().name;
        let mut all: Vec<usize> = g.iter().flat_map(|x| x.1.clone()).collect();
        all.sort_unstable();
        let want: Vec<usize> = (0..themes.len())
            .filter(|&i| themes[i].name != night)
            .collect();
        assert_eq!(all, want);
    }

    #[test]
    fn partial_theme_files_fill_in_defaults() {
        let t: Theme = serde_json::from_str(r#"{"name":"Mine","accent":[1,2,3]}"#).unwrap();
        assert_eq!(t.name, "Mine");
        assert_eq!(t.accent, [1, 2, 3]);
        assert_eq!(t.panel, Theme::zero_point().panel);
        // Theme files from before the HUD fields still load.
        assert_eq!(t.grid_style, "perspective");
    }

    #[test]
    fn hsv_round_trips_and_hues_turn_the_right_colours() {
        for c in [
            [0u8, 234, 255],
            [255, 46, 166],
            [8, 11, 24],
            [200, 200, 200],
            [0, 0, 0],
        ] {
            let (h, s, v) = to_hsv(c);
            let back = from_hsv(h, s, v);
            assert!(
                back.iter()
                    .zip(c)
                    .all(|(a, b)| (*a as i32 - b as i32).abs() <= 1),
                "{c:?} {back:?}"
            );
        }
        let t = Theme::zero_point();
        let mut h = t.hues();
        assert_eq!(t.with_hues(&h), t.with_hues(&t.hues()));
        h.primary = 120.0;
        let g = t.with_hues(&h);
        assert!((to_hsv(g.accent).0 - 120.0).abs() < 2.0);
        assert_eq!(g.accent_alt, t.accent_alt);
        assert_eq!(g.panel, t.panel);
        // Brightness is the theme's own.
        assert!((to_hsv(g.accent).2 - to_hsv(t.accent).2).abs() < 0.01);
    }

    #[test]
    fn audiform_themes_are_all_here_with_their_pictures() {
        let all = Theme::builtins();
        assert_eq!(all[0].name, "Zero Point", "Zero Point stays the default");
        assert_eq!(Theme::default().name, "Zero Point");
        let mut names: Vec<&str> = all.iter().map(|t| t.name.as_str()).collect();
        let n = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), n, "theme names are unique");
        for want in [
            "Analog",
            "Moonlight Aero",
            "Prism",
            "Grey Desktop '95",
            "Mall Pastel '95 (モール・パステル '95)",
            "Mall Pastel '95 Night (モール・パステル '95 ナイト)",
            "Phosphor",
            "Undercurrent",
        ] {
            let t = all
                .iter()
                .find(|t| t.name == want)
                .unwrap_or_else(|| panic!("{want}"));
            if !t.picture.is_empty() {
                assert!(
                    crate::pictures::bytes(&t.picture).is_some(),
                    "{want}: {}",
                    t.picture
                );
            }
            assert_eq!(t.hidden, !t.unlock.is_empty(), "{want}");
        }
    }

    #[test]
    fn typed_times_and_phrases() {
        use crate::ui::{parse_time, theme_for_phrase};
        assert_eq!(parse_time("1:02.5"), Some(62.5));
        assert_eq!(parse_time("1:00:00.000"), Some(3600.0));
        assert_eq!(parse_time(" 12.25 "), Some(12.25));
        assert_eq!(parse_time("abc"), None);
        let all = Theme::builtins();
        assert!(theme_for_phrase(&all, "1:02.5").is_none());
        assert!(theme_for_phrase(&all, "nothing").is_none());
        assert!(theme_for_phrase(&all, "").is_none());
        // The phrase from Audiform still opens the water theme.
        assert_eq!(
            theme_for_phrase(&all, "  ParisSmith ").map(|t| t.name.as_str()),
            Some("Undercurrent")
        );
        // "Smile" opened Marigold, which is no longer built in.
        assert!(theme_for_phrase(&all, "smile").is_none());
    }
}

#[cfg(test)]
mod system_light_dark {
    use super::*;

    /// A frame with the system set to `sys`, every built-in theme applied:
    /// what egui shows is the theme's own light or dark style, not the
    /// system's (a light Windows once left dark themes with white boxes).
    #[test]
    fn the_theme_not_the_system_picks_light_or_dark() {
        for sys in [egui::Theme::Light, egui::Theme::Dark] {
            for th in Theme::builtins() {
                let ctx = egui::Context::default();
                let input = egui::RawInput {
                    system_theme: Some(sys),
                    ..Default::default()
                };
                let _ = ctx.run(input.clone(), |ctx| th.apply(ctx));
                let _ = ctx.run(input, |_| {});
                let v = ctx.style().visuals.clone();
                assert_eq!(v.dark_mode, th.dark, "{} under a {sys:?} system", th.name);
                assert_eq!(
                    ctx.theme(),
                    if th.dark {
                        egui::Theme::Dark
                    } else {
                        egui::Theme::Light
                    },
                    "{}",
                    th.name
                );
            }
        }
    }
}
