// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Getting Started: a short tour shown the first time AudiForm 2 starts,
//! and the same material as a guide split into topics (Help > Getting
//! Started) for anyone who skipped it or wants a reminder.
//!
//! Each page has a small moving picture drawn here with egui (nothing is
//! loaded from files), a line saying what the feature is for, and a few
//! steps written for someone who has never used an audio editor. Skipping
//! the tour is remembered in the preferences (`guide_seen`); the guide's
//! window has a box to show it at start-up again.

use egui::{pos2, vec2, Align2, Color32, FontId, Rect, RichText, Rounding, Sense, Stroke};

use crate::i18n::{mark, tr};
use crate::state::State;
use crate::theme::{c, ca, Theme};

/// The picture a page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scene {
    Welcome,
    Waveform,
    Multitrack,
    TrackKeys,
    Headers,
    Record,
    Effects,
    Space,
    Done,
    Layers,
    EffectWindow,
    MidiTrack,
    PianoRoll,
    MidiRecord,
    SpacePlace,
    SpaceListen,
    Stems,
    StemTracks,
    Envelope,
}

/// One topic: a title, what it is for, and the steps.
pub struct Topic {
    pub title: &'static str,
    pub scene: Scene,
    pub intro: &'static str,
    pub steps: &'static [&'static str],
}

/// A group of topics in the guide's list.
pub struct Section {
    pub title: &'static str,
    pub topics: &'static [Topic],
}

pub const SECTIONS: &[Section] = &[
    Section {
        title: mark("The basics"),
        topics: &[Topic {
            title: mark("Welcome to AudiForm 2"),
            scene: Scene::Welcome,
            intro: mark("AudiForm 2 has two editors. The Waveform editor works on one recording at a time, in fine detail. The Multitrack editor lays many recordings out on tracks, to mix them into a song, a podcast or a soundtrack."),
            steps: &[
                mark("Switch editors with the Waveform and Multitrack buttons at the top of the window, or press 9 and 0."),
                mark("Press Space to play, and Space again to stop."),
                mark("Made a mistake? Ctrl+Z undoes it, one step at a time."),
            ],
        }],
    },
    Section {
        title: mark("Editing"),
        topics: &[
            Topic {
                title: mark("The Waveform editor"),
                scene: Scene::Waveform,
                intro: mark("Shows one recording as a picture of its sound: loud parts are tall, quiet parts are thin."),
                steps: &[
                    mark("Open a recording with File > Open (Ctrl+O), or drag it into the window."),
                    mark("Drag across the picture to select part of the sound."),
                    mark("Cut, Copy, Paste and Delete work on the selection, as they do on text."),
                    mark("Edit > Mix Paste blends what you copied, or a file, with what is there: on top of it, in place of it or in between, at the levels you set."),
                    mark("In a stereo or surround file, click a channel's letter (L, R, C...) at the right of its waveform to switch it off. Double-click it to solo it."),
                    mark("Pick an effect from the Effects menu, set it and press Apply to change the selection (or the whole recording when nothing is selected)."),
                ],
            },
            Topic {
                title: mark("The Multitrack editor"),
                scene: Scene::Multitrack,
                intro: mark("Each row is a track. Each block on a track is a clip: a piece of a recording, placed in time."),
                steps: &[
                    mark("Start with File > New Multitrack Session."),
                    mark("Drag recordings from the Files panel (or from your computer) onto a track."),
                    mark("Drag a clip to move it. Drag its left or right edge to shorten it."),
                    mark("Right-click a clip for more: split it, fade it, give it effects."),
                ],
            },
            Topic {
                title: mark("Overlapping clips and layers"),
                scene: Scene::Layers,
                intro: mark("Where clips on a track overlap, the one on top is heard (the ones under it come through only under its fades). Unfold the track to see every layer."),
                steps: &[
                    mark("When clips on a track overlap, a Layers key (three stacked bars) appears in the track's header, beside the volume and pan dials. Unfold Layers in the track's right-click menu does the same."),
                    mark("Click it: the track opens into one band per layer, the top layer at the top, so every clip is seen whole."),
                    mark("Drag a clip up or down into another band to change which one is heard where they overlap. Ctrl+Z undoes it."),
                    mark("Click the key again to fold the track back."),
                ],
            },
        ],
    },
    Section {
        title: mark("Tracks"),
        topics: &[
            Topic {
                title: mark("Track controls"),
                scene: Scene::TrackKeys,
                intro: mark("Every track has the same few controls on its header, at the left of the Multitrack editor."),
                steps: &[
                    mark("M mutes the track: it goes silent."),
                    mark("S solos it: only soloed tracks are heard."),
                    mark("R arms it for recording: the next recording goes onto this track."),
                    mark("The first dial is the track's volume, the second its pan (left to right). Drag up or down to turn one; double-click it to set it back."),
                    mark("The In box picks what the track records from: a microphone, one input of your audio interface, and so on."),
                ],
            },
            Topic {
                title: mark("Wider or narrower headers"),
                scene: Scene::Headers,
                intro: mark("Make the track headers as wide or as narrow as you like: they rearrange themselves to fit."),
                steps: &[
                    mark("Drag the line between the headers and the clips. Double-click it for the usual width."),
                    mark("In a narrow header a long name is cut short with \u{2026}: point at it to read it whole."),
                    mark("On a short track, volume and pan become two small dials beside M, S and R."),
                    mark("Click a track's name to rename it."),
                ],
            },
        ],
    },
    Section {
        title: mark("Recording"),
        topics: &[
            Topic {
                title: mark("Recording"),
                scene: Scene::Record,
                intro: mark("Record a voice or an instrument straight onto a track."),
                steps: &[
                    mark("Pick the track's input in its In box."),
                    mark("Press R on the track to arm it."),
                    mark("Press Shift+Space to start recording, and Space to stop."),
                    mark("Use headphones while you record, so the microphone does not pick up your speakers."),
                ],
            },
            Topic {
                title: mark("Recording into a file"),
                scene: Scene::Waveform,
                intro: mark("The Waveform editor records too: into a new file, or into the one that is open."),
                steps: &[
                    mark("Make a file with File > New Audio File, then press Shift+Space to record and Space to stop."),
                    mark("The waveform is drawn as you record, and so is the spectrum when it is showing."),
                    mark("When you stop, the view zooms out to show the whole recording."),
                    mark("A take is copied to disk while it records: if the computer stops, AudiForm 2 brings it back the next time it starts."),
                ],
            },
        ],
    },
    Section {
        title: mark("Effects"),
        topics: &[
            Topic {
                title: mark("Effects in the Waveform editor"),
                scene: Scene::EffectWindow,
                intro: mark("In the Waveform editor an effect changes the recording itself, once you press Apply."),
                steps: &[
                    mark("Select the part to change, or select nothing to change the whole recording."),
                    mark("Pick an effect from the Effects menu. Its window opens, and you hear the effect as the recording plays."),
                    mark("Set its controls as you listen. The power button turns it off and on to compare; the recording itself has not changed yet."),
                    mark("Press Apply to change the recording. Ctrl+Z takes it back."),
                    mark("To use several effects at once, press Add to Rack in each effect's window, then Apply in the Effects panel."),
                ],
            },
            Topic {
                title: mark("Effects on tracks and clips"),
                scene: Scene::Effects,
                intro: mark("In the Multitrack editor effects play live while you listen: nothing is changed for good, and you can change them or switch them off at any time."),
                steps: &[
                    mark("Select a track, then pick an effect from the Effects menu: it goes into that track's rack and its window opens."),
                    mark("The Effects panel shows the rack of the selected track (Track Effects), the selected clip (Clip Effects) or the Master. A rack holds up to 16 effects."),
                    mark("The power button beside an effect switches it off and on. Drag effects to change their order."),
                    mark("Click fx above the track headers to see every track's effects in its header."),
                    mark("To give one clip its own effects, right-click it and choose Clip Effects..."),
                    mark("The bin beside an effect in the rack takes it out."),
                ],
            },
            Topic {
                title: mark("Volume Curve"),
                scene: Scene::Envelope,
                intro: mark("Draw how loud a recording is from moment to moment, right on its waveform."),
                steps: &[
                    mark("Choose Effects > Amplitude and Compression > Volume Curve. A line appears across the waveform, or across the selection."),
                    mark("Click the line to add a point, and drag points up or down. The waveform changes as you drag, and you hear it as the recording plays."),
                    mark("Double-click or right-click a point to remove it. Smooth curves rounds the corners."),
                    mark("Press Apply to change the recording. Ctrl+Z takes it back."),
                ],
            },
            Topic {
                title: mark("Cleaning up old recordings"),
                scene: Scene::Waveform,
                intro: mark("Noise, clicks, clipped peaks, tape dropouts and missing frequencies each have a tool, all under Effects > Noise Reduction / Restoration."),
                steps: &[
                    mark("Noise Reducer takes out steady noise such as hiss and hum. It can learn the noise by itself, or from a selection that holds only noise."),
                    mark("Clicks and Mouth Noise, Clipped Peaks, Frequency Notches and Tape Dropouts scan first, then list what they found: repair one, or all of them."),
                    mark("Effects > Spectrum has the tools that work on the spectrum picture: select a sound there and heal it, or paint over it with the Spot Repair Tool."),
                ],
            },
            Topic {
                title: mark("Lining up two versions of a recording"),
                scene: Scene::Waveform,
                intro: mark("Two transfers of the same recording never run at quite the same speed. Sync Recordings makes a copy of one that keeps in step with the other."),
                steps: &[
                    mark("Open both files, then choose Effects > Sync Recordings..."),
                    mark("Pick the one to follow and the one to change, and press the button to start."),
                    mark("The synced copy opens as a new file. Put both on tracks to hear or mix them together."),
                ],
            },
        ],
    },
    Section {
        title: mark("MIDI"),
        topics: &[
            Topic {
                title: mark("MIDI tracks and instruments"),
                scene: Scene::MidiTrack,
                intro: mark("A MIDI track holds notes instead of sound. Its instrument plays them: the built-in synth, AF2 Drums, a SoundFont or a VST3 instrument."),
                steps: &[
                    mark("Right-click a track header and choose Add MIDI Track."),
                    mark("The instrument's name is on the track's header. Click it to open the instrument's settings, or the arrow beside it to pick another instrument."),
                    mark("Double-click an empty spot on a MIDI track to make a clip there."),
                    mark("Or drag a MIDI file (.mid) onto the tracks: it lands where you let go, on a new track for each of its parts."),
                ],
            },
            Topic {
                title: mark("The Piano Roll"),
                scene: Scene::PianoRoll,
                intro: mark("Double-click a MIDI clip to open it in the Piano Roll. Each note is a bar: higher notes sit higher up, longer notes are longer."),
                steps: &[
                    mark("With the Draw tool, click to add a note. Drag a note's middle to move it, or one of its ends to make it longer or shorter."),
                    mark("Right-click a note to delete it."),
                    mark("Notes snap to the grid. Hold Alt to place one freely."),
                    mark("Quantize pulls notes onto the grid. The lane under the roll sets each note's velocity: how hard it is played."),
                ],
            },
            Topic {
                title: mark("Recording MIDI"),
                scene: Scene::MidiRecord,
                intro: mark("Play a MIDI keyboard into a MIDI track and the notes are kept, ready to edit."),
                steps: &[
                    mark("Connect the keyboard and pick it in the MIDI track's input box, or leave it on All MIDI inputs."),
                    mark("Press R on the MIDI track to arm it."),
                    mark("Press Shift+Space to record and Space to stop. The notes land in a clip on the track."),
                    mark("Multitrack > Export > MIDI File... saves the notes for other programs."),
                ],
            },
        ],
    },
    Section {
        title: mark("3D Space"),
        topics: &[
            Topic {
                title: mark("3D Space"),
                scene: Scene::Space,
                intro: mark("3D Space places each track in a room around the listener (5.1 up to 7.1.4, with height) instead of only left and right."),
                steps: &[
                    mark("Open the 3D Space panel from the Window menu."),
                    mark("Pick a speaker layout and press Turn On 3D Space."),
                    mark("Tracks keep their pans, so one session can hold a stereo mix and a surround mix."),
                ],
            },
            Topic {
                title: mark("Placing tracks in the room"),
                scene: Scene::SpacePlace,
                intro: mark("The panel shows the room from above, with the front at the top. Each track is a dot; a stereo track is a pair, L and R, around a diamond."),
                steps: &[
                    mark("Drag a dot (or a stereo track's diamond) to move the track around the listener."),
                    mark("Drag L or R to make a stereo track wider or narrower."),
                    mark("Turn the mouse wheel over a dot to raise or lower it."),
                    mark("With Snap on, spots snap to the speakers. Hold Alt while dragging to place one freely."),
                ],
            },
            Topic {
                title: mark("5.1 tracks and 3D Buses"),
                scene: Scene::SpacePlace,
                intro: mark("A 5.1 file is already a mix for the speakers around you. In 3D Space each of its channels plays from its own speaker."),
                steps: &[
                    mark("Choose Multitrack > Tracks > Add 5.1 Track (or right-click a track), then drag a 5.1 file onto it. Its speakers light up in the 3D Space panel."),
                    mark("If channels play from the wrong speakers, right-click the clip, choose Clip Properties... and pick the file's channel order, or a speaker for each channel."),
                    mark("Add 3D Bus makes a bus with a channel for every speaker. Tracks sent to it keep their places, and its effects work on all speakers at once."),
                    mark("Multitrack > Mixdown Session to New File > Entire Session > 5.1 mixes the session to a 5.1 file in the Waveform editor. Drag it onto a track and it plays from the same speakers again."),
                ],
            },
            Topic {
                title: mark("Listening and exporting"),
                scene: Scene::SpaceListen,
                intro: mark("You don't need a room full of speakers to work in 3D Space."),
                steps: &[
                    mark("Listen on stereo speakers, on headphones, or on a speaker for every channel."),
                    mark("On headphones, each speaker is heard around your head (binaural)."),
                    mark("Export Speaker Bed... in the 3D Space panel writes every speaker channel to one multichannel WAV."),
                    mark("In the Waveform editor, Effects > Stereo Imagery > Spatialize to Surround... puts a stereo file into a room the same way."),
                ],
            },
        ],
    },
    Section {
        title: mark("AI Stems"),
        topics: &[
            Topic {
                title: mark("Splitting a recording into stems"),
                scene: Scene::Stems,
                intro: mark("AI Stems splits a mixed recording into its parts, called stems: vocals, drums, bass, guitar, piano and the rest. It runs on this computer."),
                steps: &[
                    mark("Open the AI Stems panel from the Window menu, or choose Effects > Special > AI Stem Separation..."),
                    mark("Pick a section, such as Vocals, Drums or Enhancement, then a model from one of its lists. Each shows its quality score (SDR: higher is cleaner) and its size."),
                    mark("Open a file in the Waveform editor, select a clip, or pick a file in the Files panel, then press Separate. Anything not downloaded yet is downloaded first."),
                    mark("The stems open in the Files panel. Save the ones you want to keep: the rest are deleted when AudiForm 2 closes."),
                ],
            },
            Topic {
                title: mark("Stems from a clip"),
                scene: Scene::StemTracks,
                intro: mark("Separate a clip in the Multitrack editor and its stems can go straight onto tracks of their own."),
                steps: &[
                    mark("Select the clip and press Separate in the AI Stems panel."),
                    mark("When it is done, press Add Tracks: each stem gets its own track under the clip's track, with that track's effects and settings."),
                    mark("One Ctrl+Z removes them all again."),
                ],
            },
            Topic {
                title: mark("Several files, one after another"),
                scene: Scene::Stems,
                intro: mark("Separate or clean up a whole list of files without waiting for each one."),
                steps: &[
                    mark("Pick the files in the Files panel: Ctrl+click adds one, Shift+click picks a run of them."),
                    mark("Press Separate in the AI Stems panel. They run in order, and you can keep working."),
                    mark("Each file's results open in the Files panel as it finishes."),
                    mark("Choose Files... runs files from your computer without opening them first."),
                ],
            },
            Topic {
                title: mark("Finding the right model"),
                scene: Scene::Stems,
                intro: mark("There are models for dozens of instruments, and for repairing sound."),
                steps: &[
                    mark("Type an instrument in the search box above the sections. When no model is made for it, the closest ones are listed."),
                    mark("The Stereo section has models that find the center of a stereo recording or its speakers, and can make a 5.1 file from it. CenterWide can also use Jazzpear's surrounds."),
                    mark("To add a model of your own, put its .ckpt and .yaml files in the models folder (the Import Model box opens it). Move To on its card lists it in another section."),
                ],
            },
        ],
    },
];

/// The last page of the tour.
const DONE: Topic = Topic {
    title: mark("You're ready"),
    scene: Scene::Done,
    intro: mark("That's the tour. Everything in it, and a little more, is in Help > Getting Started whenever you want it."),
    steps: &[
        mark("Point at any button to see what it does."),
        mark("Something wrong? Help > Report a Problem... writes it up for you to send."),
        mark("Help > Getting Started has these guides, split into topics."),
    ],
};

/// The tour's pages: (section, topic) in [`SECTIONS`], then [`DONE`].
const TOUR: &[(usize, usize)] = &[
    (0, 0),
    (1, 1),
    (2, 0),
    (3, 0),
    (4, 1),
    (5, 0),
    (6, 1),
    (7, 0),
];

/// The tour's page `k` ([`DONE`] after the last topic).
pub fn tour_page(k: usize) -> &'static Topic {
    match TOUR.get(k) {
        Some(&(s, t)) => &SECTIONS[s].topics[t],
        None => &DONE,
    }
}

/// How many pages the tour has.
pub fn tour_len() -> usize {
    TOUR.len() + 1
}

/// Whether the guide is open, as which, and where it is.
#[derive(Debug, Clone, Default)]
pub struct GuideUi {
    pub open: bool,
    /// The tour (page by page) rather than the guide's topic list.
    pub tour: bool,
    pub page: usize,
    pub section: usize,
    pub topic: usize,
}

impl GuideUi {
    /// The tour from its first page.
    pub fn start_tour(&mut self) {
        *self = GuideUi {
            open: true,
            tour: true,
            ..Default::default()
        };
    }

    /// The guide's topic list (Help > Getting Started).
    pub fn open_guide(&mut self) {
        self.open = true;
        self.tour = false;
    }
}

/// At start-up: the tour, unless it was skipped or finished before.
pub fn on_start(st: &mut State) {
    if !st.prefs.guide_seen {
        st.guide.start_tour();
    }
}

/// The tour ends (skipped or done): it is not shown at start-up again.
fn tour_over(st: &mut State, skipped: bool) {
    st.guide.open = false;
    if !st.prefs.guide_seen {
        st.prefs.guide_seen = true;
        st.prefs.save();
    }
    if skipped {
        st.toast(tr("The guide is in Help > Getting Started whenever you want it.").to_string());
    }
}

/// The guide's window, when open.
pub fn window(ctx: &egui::Context, st: &mut State) {
    if !st.guide.open {
        return;
    }
    let th = st.theme.clone();
    let t = ctx.input(|i| i.time);
    if th.motion > 0.0 {
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    }
    let mut open = true;
    let title = if st.guide.tour {
        tr("Getting Started")
    } else {
        tr("Getting Started: Guide")
    };
    let size = if st.guide.tour {
        vec2(640.0, 530.0)
    } else {
        vec2(860.0, 620.0)
    };
    crate::ui::popup(ctx, egui::Id::new("af2-guide-popup"), title)
        .id(egui::Id::new("af2-guide"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .fixed_size(size)
        .show(ctx, |ui| {
            if st.guide.tour {
                tour(ui, st, &th, t);
            } else {
                guide(ui, st, &th, t);
            }
        });
    if !open {
        if st.guide.tour {
            tour_over(st, true);
        } else {
            st.guide.open = false;
        }
    }
}

fn tour(ui: &mut egui::Ui, st: &mut State, th: &Theme, t: f64) {
    let n = tour_len();
    let k = st.guide.page.min(n - 1);
    let page = tour_page(k);
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 200.0), Sense::hover());
    draw_scene(
        ui.painter(),
        r,
        page.scene,
        th,
        t * th.motion.max(0.0) as f64,
    );
    ui.add_space(8.0);
    topic_text(ui, page, th);
    if k == 0 {
        ui.add_space(6.0);
        theme_pick(ui, st, th);
    }
    // The page dots, Skip and Back / Next at the bottom.
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
        ui.horizontal(|ui| {
            let last = k + 1 == n;
            if ui
                .button(tr("Skip"))
                .on_hover_text(tr("Close the tour. It stays in Help > Getting Started."))
                .clicked()
            {
                tour_over(st, true);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let next = if last { tr("Done") } else { tr("Next") };
                if ui
                    .add(egui::Button::new(RichText::new(next).strong()).min_size(vec2(80.0, 24.0)))
                    .clicked()
                {
                    if last {
                        tour_over(st, false);
                    } else {
                        st.guide.page = k + 1;
                    }
                }
                if ui
                    .add_enabled(k > 0, egui::Button::new(tr("Back")))
                    .clicked()
                {
                    st.guide.page = k - 1;
                }
                ui.add_space(12.0);
                // One dot per page, the current one lit; a click goes there.
                for j in (0..n).rev() {
                    let (d, resp) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::click());
                    let col = if j == k {
                        c(th.accent)
                    } else {
                        ca(th.text_dim, 120)
                    };
                    ui.painter()
                        .circle_filled(d.center(), if j == k { 4.0 } else { 3.0 }, col);
                    if resp.clicked() {
                        st.guide.page = j;
                    }
                }
            });
        });
    });
}

/// The tour's first page: pick a look now, from the themes Settings >
/// Appearance lists (not the secret ones). It takes effect at once.
fn theme_pick(ui: &mut egui::Ui, st: &mut State, th: &Theme) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(tr("Pick a theme:")).strong());
        let now = st.theme_base.name.clone();
        let mut chosen = None;
        egui::ComboBox::from_id_salt("af2-tour-theme")
            .selected_text(&now)
            .width(220.0)
            .show_ui(ui, |ui| {
                for (head, idx) in crate::theme::grouped(&st.themes) {
                    let shown: Vec<&Theme> =
                        idx.into_iter().map(|i| &st.themes[i]).filter(|t| !t.hidden).collect();
                    if shown.is_empty() {
                        continue;
                    }
                    if let Some(h) = head {
                        ui.separator();
                        ui.label(RichText::new(h).small().color(c(th.text_dim)));
                    }
                    for t in shown {
                        if ui.selectable_label(t.name == now, &t.name).clicked() {
                            chosen = Some(t.clone());
                        }
                    }
                }
            });
        if let Some(t) = chosen {
            let dir = crate::state::data_dir();
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join("theme.txt"), &t.name);
            st.set_theme(t);
        }
    });
    ui.label(
        RichText::new(tr("You can change it any time in Settings > Appearance."))
            .small()
            .color(c(th.text_dim)),
    );
}

fn guide(ui: &mut egui::Ui, st: &mut State, th: &Theme, t: f64) {
    let g = &mut st.guide;
    g.section = g.section.min(SECTIONS.len() - 1);
    g.topic = g.topic.min(SECTIONS[g.section].topics.len() - 1);
    let mut pick: Option<(usize, usize)> = None;
    let mut start_tour = false;
    ui.horizontal_top(|ui| {
        // The topics, by section.
        ui.vertical(|ui| {
            ui.set_width(210.0);
            ui.spacing_mut().item_spacing.y = 1.0;
            egui::ScrollArea::vertical()
                .id_salt("af2-guide-topics")
                .max_height((ui.ctx().screen_rect().height() - 250.0).clamp(300.0, 660.0))
                .show(ui, |ui| {
                    for (s, sec) in SECTIONS.iter().enumerate() {
                        ui.add_space(4.0);
                        ui.label(RichText::new(tr(sec.title)).strong().color(c(th.accent)));
                        for (k, tp) in sec.topics.iter().enumerate() {
                            let on = s == st.guide.section && k == st.guide.topic;
                            if ui.selectable_label(on, tr(tp.title)).clicked() {
                                pick = Some((s, k));
                            }
                        }
                    }
                });
            ui.add_space(8.0);
            if ui
                .button(tr("Take the Tour"))
                .on_hover_text(tr("The short tour shown when AudiForm 2 first starts"))
                .clicked()
            {
                start_tour = true;
            }
            let mut at_start = !st.prefs.guide_seen;
            if ui
                .checkbox(&mut at_start, tr("Show the tour at start-up"))
                .changed()
            {
                st.prefs.guide_seen = !at_start;
                st.prefs.save();
            }
        });
        ui.separator();
        ui.vertical(|ui| {
            let tp = &SECTIONS[st.guide.section].topics[st.guide.topic];
            let w = ui.available_width();
            let (r, _) = ui.allocate_exact_size(vec2(w, 200.0), Sense::hover());
            draw_scene(ui.painter(), r, tp.scene, th, t * th.motion.max(0.0) as f64);
            ui.add_space(8.0);
            egui::ScrollArea::vertical()
                .id_salt("af2-guide-text")
                .show(ui, |ui| topic_text(ui, tp, th));
        });
    });
    if let Some((s, k)) = pick {
        st.guide.section = s;
        st.guide.topic = k;
    }
    if start_tour {
        st.guide.start_tour();
    }
}

/// A topic's title, what it is for and its numbered steps.
fn topic_text(ui: &mut egui::Ui, tp: &Topic, th: &Theme) {
    ui.label(
        RichText::new(tr(tp.title))
            .size(20.0)
            .strong()
            .color(c(th.text)),
    );
    ui.add_space(2.0);
    ui.label(RichText::new(tr(tp.intro)).color(c(th.text)));
    ui.add_space(6.0);
    // Dim, but no dimmer than reads on the window.
    let steps = crate::theme::readable(
        &[th.panel, th.panel_raised],
        &[th.text_dim, th.text],
        crate::theme::READ_TEXT,
    );
    for (k, s) in tp.steps.iter().enumerate() {
        ui.horizontal_top(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(20.0, 18.0), Sense::hover());
            ui.painter()
                .circle_filled(r.center(), 8.0, ca(th.accent, 60));
            ui.painter().text(
                r.center(),
                Align2::CENTER_CENTER,
                format!("{}", k + 1),
                FontId::proportional(11.0),
                c(th.accent),
            );
            ui.add(egui::Label::new(RichText::new(tr(s)).color(c(steps))).wrap());
        });
    }
}

// ------------------------------------------------------------ the pictures

/// Draws `scene` in `r` at time `t` (seconds; 0 holds a still frame).
pub fn draw_scene(p: &egui::Painter, r: Rect, scene: Scene, th: &Theme, t: f64) {
    let p = p.with_clip_rect(r);
    p.rect_filled(r, Rounding::same(8.0), c(th.wave_background));
    p.rect_stroke(
        r,
        Rounding::same(8.0),
        Stroke::new(1.0_f32, ca(th.border, 200)),
    );
    let r = r.shrink(14.0);
    match scene {
        Scene::Welcome => welcome(&p, r, th, t),
        Scene::Waveform => waveform(&p, r, th, t),
        Scene::Multitrack => multitrack(&p, r, th, t),
        Scene::TrackKeys => track_keys(&p, r, th, t),
        Scene::Headers => headers(&p, r, th, t),
        Scene::Record => record(&p, r, th, t),
        Scene::Effects => effects(&p, r, th, t),
        Scene::Space => space(&p, r, th, t),
        Scene::Done => done(&p, r, th, t),
        Scene::Layers => layers(&p, r, th, t),
        Scene::EffectWindow => effect_window(&p, r, th, t),
        Scene::MidiTrack => midi_track(&p, r, th, t),
        Scene::PianoRoll => piano_roll(&p, r, th, t),
        Scene::MidiRecord => midi_record(&p, r, th, t),
        Scene::SpacePlace => space_place(&p, r, th, t),
        Scene::SpaceListen => space_listen(&p, r, th, t),
        Scene::Stems => stems(&p, r, th, t),
        Scene::StemTracks => stem_tracks(&p, r, th, t),
        Scene::Envelope => envelope(&p, r, th, t),
    }
}

/// A gain line over a waveform: one point moves, and the wave with it.
fn envelope(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    let s = swing(t, 5.0);
    let pts = [(0.0, 0.5), (0.28, 0.5), (0.5, 0.12 + 0.7 * s), (0.72, 0.5), (1.0, 0.5)];
    let level = |x: f32| {
        let k = pts.windows(2).position(|w| x <= w[1].0).unwrap_or(pts.len() - 2);
        let (a, b) = (pts[k], pts[k + 1]);
        a.1 + (b.1 - a.1) * ((x - a.0) / (b.0 - a.0)).clamp(0.0, 1.0)
    };
    let at = |x: f32, y: f32| pos2(r.left() + x * r.width(), r.bottom() - y * r.height());
    let n = (r.width() / 2.0) as usize;
    for k in 0..n {
        let x = k as f32 / n as f32;
        let h = (wave_at(x, 1.3) * 2.0 * level(x)).min(1.0) * r.height() * 0.48;
        let q = at(x, 0.5);
        p.line_segment([q - vec2(0.0, h), q + vec2(0.0, h)], Stroke::new(1.2_f32, c(th.wave_peak)));
    }
    p.add(egui::Shape::line(pts.iter().map(|q| at(q.0, q.1)).collect(), Stroke::new(2.0_f32, c(th.text))));
    for (k, q) in pts.iter().enumerate() {
        p.circle(at(q.0, q.1), if k == 2 { 6.0 } else { 4.0 }, c(th.accent), Stroke::new(1.5_f32, c(th.text)));
    }
}

/// A smooth 0..1..0 swing with period `secs`.
fn swing(t: f64, secs: f64) -> f32 {
    (0.5 - 0.5 * (t / secs * std::f64::consts::TAU).cos()) as f32
}

/// 0..1 through each `secs`.
fn phase(t: f64, secs: f64) -> f32 {
    ((t / secs).fract()) as f32
}

/// A made-up but musical-looking wave: its height at 0..1 across.
fn wave_at(x: f32, seed: f32) -> f32 {
    let a = (x * 37.0 + seed).sin() * 0.5 + (x * 91.0 + seed * 2.0).sin() * 0.3;
    let env = 0.35 + 0.65 * ((x * 5.0 + seed).sin() * 0.5 + 0.5);
    (a * env).abs().min(1.0)
}

/// A waveform in `r`.
fn draw_wave(p: &egui::Painter, r: Rect, col: Color32, seed: f32) {
    let n = (r.width() / 2.0).max(2.0) as usize;
    for k in 0..n {
        let f = k as f32 / n as f32;
        let x = r.left() + f * r.width();
        let h = wave_at(f, seed) * r.height() * 0.48;
        p.line_segment(
            [pos2(x, r.center().y - h), pos2(x, r.center().y + h)],
            Stroke::new(1.5_f32, col),
        );
    }
}

/// A clip: a coloured block with a title bar and its wave.
fn draw_clip(p: &egui::Painter, r: Rect, col: [u8; 3], name: &str, th: &Theme, seed: f32) {
    p.rect_filled(r, Rounding::same(3.0), ca(col, 70));
    let bar = Rect::from_min_size(r.min, vec2(r.width(), 13.0));
    p.rect_filled(bar, Rounding::same(3.0), ca(col, 170));
    p.text(
        bar.left_center() + vec2(4.0, 0.0),
        Align2::LEFT_CENTER,
        name,
        FontId::proportional(9.5),
        c(th.background),
    );
    draw_wave(
        p,
        Rect::from_min_max(
            pos2(r.left() + 2.0, bar.bottom() + 2.0),
            pos2(r.right() - 2.0, r.bottom() - 2.0),
        ),
        c(col),
        seed,
    );
    p.rect_stroke(r, Rounding::same(3.0), Stroke::new(1.0_f32, ca(col, 220)));
}

/// The mouse pointer at `at`.
fn pointer(p: &egui::Painter, at: egui::Pos2, th: &Theme) {
    let pts = vec![
        at,
        at + vec2(0.0, 16.0),
        at + vec2(4.5, 12.0),
        at + vec2(8.0, 18.5),
        at + vec2(10.5, 17.0),
        at + vec2(7.0, 11.0),
        at + vec2(12.0, 11.0),
    ];
    p.add(egui::Shape::convex_polygon(
        vec![pts[0], pts[1], pts[6]],
        c(th.text),
        Stroke::NONE,
    ));
    p.add(egui::Shape::closed_line(
        pts,
        Stroke::new(1.2_f32, c(th.background)),
    ));
}

/// A letter key as a track header draws it.
fn key(p: &egui::Painter, r: Rect, label: &str, on: bool, col: [u8; 3], th: &Theme) {
    p.rect_filled(
        r,
        Rounding::same(3.0),
        if on { c(col) } else { ca(th.background, 160) },
    );
    p.rect_stroke(
        r,
        Rounding::same(3.0),
        Stroke::new(1.0_f32, ca(th.text_dim, 160)),
    );
    crate::track_views::key_letter(p, r, label, if on { c(th.background) } else { c(th.text) });
}

/// A small dial at `ctr` turned to `f` (0..1).
fn knob(p: &egui::Painter, ctr: egui::Pos2, rad: f32, f: f32, th: &Theme) {
    let a0 = std::f32::consts::PI * 0.75;
    let sweep = std::f32::consts::PI * 1.5;
    p.circle_filled(ctr, rad, c(th.panel_raised));
    let pts: Vec<_> = (0..=24)
        .map(|k| {
            let a = a0 + sweep * f * k as f32 / 24.0;
            ctr + vec2(a.cos(), a.sin()) * (rad + 2.0)
        })
        .collect();
    p.add(egui::Shape::line(pts, Stroke::new(2.0_f32, c(th.accent))));
    let a = a0 + sweep * f;
    p.line_segment(
        [ctr, ctr + vec2(a.cos(), a.sin()) * rad],
        Stroke::new(2.0_f32, c(th.text)),
    );
}

fn label(p: &egui::Painter, at: egui::Pos2, align: Align2, text: &str, size: f32, col: Color32) {
    p.text(at, align, text, FontId::proportional(size), col);
}

fn welcome(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    let lit = phase(t, 6.0) < 0.5;
    let half = (r.width() - 20.0) / 2.0;
    for (k, name) in [tr("Waveform"), tr("Multitrack")].iter().enumerate() {
        let card = Rect::from_min_size(
            pos2(r.left() + k as f32 * (half + 20.0), r.top()),
            vec2(half, r.height()),
        );
        let on = (k == 0) == lit;
        p.rect_filled(
            card,
            Rounding::same(6.0),
            ca(th.panel_raised, if on { 255 } else { 150 }),
        );
        p.rect_stroke(
            card,
            Rounding::same(6.0),
            Stroke::new(
                if on { 2.0_f32 } else { 1.0 },
                if on { c(th.accent) } else { ca(th.border, 200) },
            ),
        );
        label(
            p,
            card.center_top() + vec2(0.0, 16.0),
            Align2::CENTER_CENTER,
            name,
            15.0,
            c(th.text),
        );
        let body = Rect::from_min_max(card.min + vec2(14.0, 34.0), card.max - vec2(14.0, 12.0));
        if k == 0 {
            draw_wave(p, body, c(th.wave_peak), 1.0);
        } else {
            let lane_h = body.height() / 3.0;
            for j in 0..3 {
                let y = body.top() + j as f32 * lane_h;
                let x0 = body.left() + [0.0, 0.3, 0.12][j] * body.width();
                let w = [0.5, 0.55, 0.7][j] * body.width();
                draw_clip(
                    p,
                    Rect::from_min_size(pos2(x0, y + 2.0), vec2(w, lane_h - 4.0)),
                    th.track_colors.get(j).copied().unwrap_or(th.accent),
                    "",
                    th,
                    j as f32 * 2.0,
                );
            }
        }
    }
}

fn waveform(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    let lane = Rect::from_min_max(r.min + vec2(0.0, 6.0), r.max - vec2(0.0, 6.0));
    draw_wave(p, lane, c(th.wave_peak), 3.0);
    // A selection dragged out, then played through.
    let f = phase(t, 5.0);
    let a = 0.3;
    let b = a + 0.4 * (f / 0.4).min(1.0);
    let sel = Rect::from_min_max(
        pos2(lane.left() + a * lane.width(), lane.top()),
        pos2(lane.left() + b * lane.width(), lane.bottom()),
    );
    p.rect_filled(
        sel,
        Rounding::ZERO,
        ca(th.selection, th.selection_alpha.max(60)),
    );
    if f < 0.4 {
        pointer(p, pos2(sel.right(), lane.center().y + 20.0), th);
    } else {
        let x = sel.left() + sel.width() * ((f - 0.4) / 0.6);
        p.line_segment(
            [pos2(x, lane.top()), pos2(x, lane.bottom())],
            Stroke::new(2.0_f32, c(th.playhead)),
        );
    }
}

fn multitrack(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    let head_w = 90.0;
    let lane_h = r.height() / 3.0;
    let names = [tr("Vocals"), tr("Guitar"), tr("Drums")];
    let drag = swing(t, 4.0);
    for (j, name) in names.iter().enumerate() {
        let y = r.top() + j as f32 * lane_h;
        let head = Rect::from_min_size(pos2(r.left(), y + 2.0), vec2(head_w - 6.0, lane_h - 4.0));
        p.rect_filled(head, Rounding::same(3.0), c(th.panel_raised));
        let col = th.track_colors.get(j).copied().unwrap_or(th.accent);
        p.rect_filled(
            Rect::from_min_size(head.min, vec2(4.0, head.height())),
            Rounding::ZERO,
            c(col),
        );
        label(
            p,
            head.left_center() + vec2(10.0, 0.0),
            Align2::LEFT_CENTER,
            name,
            11.0,
            c(th.text),
        );
        let lanes_w = r.width() - head_w;
        let (x0, w) = match j {
            0 => (0.05 + 0.3 * drag, 0.4),
            1 => (0.25, 0.5),
            _ => (0.0, 0.85),
        };
        let clip = Rect::from_min_size(
            pos2(r.left() + head_w + x0 * lanes_w, y + 3.0),
            vec2(w * lanes_w, lane_h - 6.0),
        );
        draw_clip(p, clip, col, name, th, j as f32 * 1.7);
        if j == 0 {
            pointer(p, clip.center(), th);
        }
    }
}

fn track_keys(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    let head = Rect::from_center_size(r.center(), vec2(300.0, 120.0));
    p.rect_filled(head, Rounding::same(4.0), c(th.panel_raised));
    p.rect_filled(
        Rect::from_min_size(head.min, vec2(5.0, head.height())),
        Rounding::ZERO,
        c(th.accent),
    );
    label(
        p,
        head.min + vec2(16.0, 18.0),
        Align2::LEFT_CENTER,
        &tr("Vocals"),
        14.0,
        c(th.text),
    );
    // M, S, R light in turn, each named below.
    let step = (phase(t, 6.0) * 3.0) as usize;
    let keys = [
        ("M", tr("Mute"), th.mute_key()),
        ("S", tr("Solo"), th.solo_key()),
        ("R", tr("Record"), th.arm_key()),
    ];
    for (k, (l, name, col)) in keys.iter().enumerate() {
        let kr = Rect::from_min_size(
            pos2(head.right() - 96.0 + k as f32 * 30.0, head.top() + 8.0),
            vec2(24.0, 22.0),
        );
        let on = step == k;
        key(p, kr, l, on, *col, th);
        if on {
            label(
                p,
                kr.center_bottom() + vec2(0.0, 12.0),
                Align2::CENTER_CENTER,
                name,
                11.0,
                c(*col),
            );
        }
    }
    // Volume and pan dials turning.
    let y = head.top() + 70.0;
    knob(
        p,
        pos2(head.left() + 34.0, y),
        11.0,
        0.3 + 0.4 * swing(t, 5.0),
        th,
    );
    label(
        p,
        pos2(head.left() + 52.0, y),
        Align2::LEFT_CENTER,
        &tr("Volume"),
        11.0,
        c(th.text_dim),
    );
    knob(
        p,
        pos2(head.left() + 150.0, y),
        11.0,
        0.5 + 0.35 * (swing(t, 3.5) - 0.5),
        th,
    );
    label(
        p,
        pos2(head.left() + 168.0, y),
        Align2::LEFT_CENTER,
        &tr("Pan"),
        11.0,
        c(th.text_dim),
    );
    // The input row.
    let input = Rect::from_min_size(
        pos2(head.left() + 16.0, head.bottom() - 26.0),
        vec2(head.width() - 32.0, 18.0),
    );
    p.rect_stroke(
        input,
        Rounding::same(3.0),
        Stroke::new(1.0_f32, ca(th.text_dim, 150)),
    );
    label(
        p,
        input.left_center() + vec2(6.0, 0.0),
        Align2::LEFT_CENTER,
        &tr("In: Microphone"),
        10.0,
        c(th.text),
    );
}

fn headers(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    // A header narrowing and widening: the name gives way first.
    let f = swing(t, 6.0);
    let w = 140.0 + 220.0 * f;
    let head = Rect::from_min_size(pos2(r.left() + 10.0, r.center().y - 34.0), vec2(w, 68.0));
    p.rect_filled(head, Rounding::same(4.0), c(th.panel_raised));
    p.rect_filled(
        Rect::from_min_size(head.min, vec2(5.0, head.height())),
        Rounding::ZERO,
        c(th.accent),
    );
    let keys_w = 3.0 * 22.0;
    let name_w = (w - keys_w - 24.0).max(10.0);
    let full = tr("Lead Vocal, second verse");
    let font = FontId::proportional(12.0);
    let shown = {
        let fits = |s: &str| {
            p.layout_no_wrap(s.to_string(), font.clone(), Color32::WHITE)
                .size()
                .x
                <= name_w
        };
        if fits(&full) {
            full.to_string()
        } else {
            let chars: Vec<char> = full.chars().collect();
            let mut n = chars.len();
            while n > 1 && !fits(&(chars[..n].iter().collect::<String>() + "\u{2026}")) {
                n -= 1;
            }
            chars[..n].iter().collect::<String>() + "\u{2026}"
        }
    };
    label(
        p,
        head.min + vec2(12.0, 16.0),
        Align2::LEFT_CENTER,
        &shown,
        12.0,
        c(th.text),
    );
    for (k, (l, col)) in [
        ("M", th.mute_key()),
        ("S", th.solo_key()),
        ("R", th.arm_key()),
    ]
    .iter()
    .enumerate()
    {
        let kr = Rect::from_min_size(
            pos2(
                head.right() - keys_w - 4.0 + k as f32 * 22.0,
                head.top() + 6.0,
            ),
            vec2(19.0, 18.0),
        );
        key(p, kr, l, false, *col, th);
    }
    let y = head.top() + 48.0;
    knob(p, pos2(head.left() + 22.0, y), 9.0, 0.5, th);
    knob(p, pos2(head.left() + 50.0, y), 9.0, 0.5, th);
    if w > 220.0 {
        label(
            p,
            pos2(head.left() + 64.0, y),
            Align2::LEFT_CENTER,
            "+0  0",
            11.0,
            c(th.accent),
        );
    }
    // The line being dragged, with the pointer on it.
    p.line_segment(
        [
            pos2(head.right() + 4.0, r.top()),
            pos2(head.right() + 4.0, r.bottom()),
        ],
        Stroke::new(2.0_f32, ca(th.accent, 200)),
    );
    pointer(p, pos2(head.right() + 2.0, r.center().y + 40.0), th);
}

fn layers(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    // Folded for the first half, unfolded for the second: the clip under
    // the other one comes out into a band of its own.
    let f = phase(t, 6.0);
    let open = ((f - 0.4) / 0.2).clamp(0.0, 1.0);
    let open = open * open * (3.0 - 2.0 * open);
    let lane = Rect::from_min_size(
        r.min + vec2(140.0, 24.0),
        vec2(r.width() - 160.0, 70.0 + 70.0 * open),
    );
    p.rect_filled(lane, Rounding::same(3.0), ca(th.panel, 120));
    let col = th.track_colors.first().copied().unwrap_or(th.accent);
    let col2 = th.track_colors.get(2).copied().unwrap_or(th.accent_alt);
    let band = lane.height() / (1.0 + open);
    let low = Rect::from_min_size(
        pos2(lane.left() + 10.0, lane.top() + band * open + 4.0),
        vec2(lane.width() * 0.62, band - 8.0),
    );
    let up = Rect::from_min_size(
        pos2(lane.left() + lane.width() * 0.4, lane.top() + 4.0),
        vec2(lane.width() * 0.5, band - 8.0),
    );
    draw_clip(p, low, col, &tr("Verse"), th, 2.0);
    if open < 0.5 {
        // Folded: the clip on top hides what lies under it.
        p.rect_filled(up, Rounding::same(3.0), c(th.panel));
    }
    draw_clip(p, up, col2, &tr("Fix"), th, 6.0);
    if open > 0.0 {
        let line_y = lane.top() + band;
        p.line_segment(
            [pos2(lane.left(), line_y), pos2(lane.right(), line_y)],
            Stroke::new(1.0_f32, ca(th.grid, (200.0 * open) as u8)),
        );
    }
    // The track's header, with the Layers key at the end of its dial row.
    let head = Rect::from_min_max(pos2(r.left() + 10.0, lane.top()), pos2(lane.left() - 6.0, lane.bottom()));
    p.rect_filled(head, Rounding::same(4.0), c(th.panel_raised));
    label(
        p,
        head.min + vec2(8.0, 12.0),
        Align2::LEFT_CENTER,
        &tr("Vocals"),
        11.0,
        c(th.text),
    );
    let lit = open > 0.5;
    let k = Rect::from_min_size(pos2(head.right() - 28.0, head.top() + 32.0), vec2(22.0, 17.0));
    p.rect_filled(k, Rounding::same(3.0), if lit { c(th.accent) } else { c(th.panel) });
    p.rect_stroke(k, Rounding::same(3.0), Stroke::new(1.0_f32, ca(th.border, 220)));
    for j in 0..3 {
        let bar = Rect::from_min_size(
            pos2(k.left() + 4.0 + j as f32 * 3.0, k.top() + 3.5 + j as f32 * 3.6),
            vec2(k.width() - 14.0, 2.6),
        );
        p.rect_filled(bar, Rounding::same(1.0), if lit { c(th.background) } else { c(th.text) });
    }
    if f < 0.4 {
        pointer(p, k.center() + vec2(4.0, 3.0), th);
    }
}

fn record(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    let head = Rect::from_min_size(r.min + vec2(0.0, 40.0), vec2(110.0, 80.0));
    p.rect_filled(head, Rounding::same(4.0), c(th.panel_raised));
    label(
        p,
        head.min + vec2(10.0, 14.0),
        Align2::LEFT_CENTER,
        &tr("Vocals"),
        12.0,
        c(th.text),
    );
    key(
        p,
        Rect::from_min_size(head.min + vec2(10.0, 30.0), vec2(24.0, 22.0)),
        "R",
        true,
        th.arm_key(),
        th,
    );
    let lane = Rect::from_min_max(
        pos2(head.right() + 8.0, head.top()),
        pos2(r.right(), head.bottom()),
    );
    p.rect_filled(lane, Rounding::same(3.0), ca(th.panel, 120));
    let f = phase(t, 6.0);
    let rec = Rect::from_min_max(
        pos2(lane.left() + 10.0, lane.top() + 4.0),
        pos2(
            lane.left() + 10.0 + (lane.width() - 20.0) * f,
            lane.bottom() - 4.0,
        ),
    );
    if rec.width() > 2.0 {
        draw_clip(p, rec, th.arm_key(), "", th, 4.0);
    }
    p.line_segment(
        [
            pos2(rec.right(), lane.top() - 6.0),
            pos2(rec.right(), lane.bottom() + 6.0),
        ],
        Stroke::new(2.0_f32, c(th.playhead)),
    );
    // A blinking REC light.
    if phase(t, 1.0) < 0.6 {
        p.circle_filled(pos2(r.left() + 10.0, r.top() + 12.0), 6.0, c(th.arm_key()));
    }
    label(
        p,
        pos2(r.left() + 22.0, r.top() + 12.0),
        Align2::LEFT_CENTER,
        &tr("Recording"),
        12.0,
        c(th.text),
    );
    label(
        p,
        pos2(r.right(), r.top() + 12.0),
        Align2::RIGHT_CENTER,
        "Shift+Space",
        12.0,
        c(th.text_dim),
    );
}


fn effects(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    let names = [tr("EQ"), tr("Compressor"), tr("Reverb")];
    let y = r.top() + 40.0;
    let bw = (r.width() - 4.0 * 30.0) / 3.0;
    let mut centres = Vec::new();
    for (k, n) in names.iter().enumerate() {
        let b = Rect::from_min_size(
            pos2(r.left() + 30.0 + k as f32 * (bw + 30.0), y - 18.0),
            vec2(bw, 36.0),
        );
        p.rect_filled(b, Rounding::same(5.0), c(th.panel_raised));
        p.rect_stroke(
            b,
            Rounding::same(5.0),
            Stroke::new(1.0_f32, ca(th.accent, 180)),
        );
        label(p, b.center(), Align2::CENTER_CENTER, n, 12.0, c(th.text));
        centres.push(b.center());
    }
    p.line_segment(
        [pos2(r.left(), y), pos2(r.right(), y)],
        Stroke::new(1.0_f32, ca(th.text_dim, 120)),
    );
    // The sound moving through the chain.
    let x = r.left() + r.width() * phase(t, 3.0);
    p.circle_filled(pos2(x, y), 5.0, c(th.accent));
    // Before and after.
    let low = Rect::from_min_max(
        pos2(r.left(), r.top() + 80.0),
        pos2(r.center().x - 10.0, r.bottom()),
    );
    let high = Rect::from_min_max(pos2(r.center().x + 10.0, r.top() + 80.0), r.max);
    draw_wave(p, low, ca(th.text_dim, 200), 5.0);
    let lit = Rect::from_center_size(high.center(), vec2(high.width(), high.height() * 0.7));
    draw_wave(p, lit, c(th.wave_peak), 5.0);
    label(
        p,
        low.center_top(),
        Align2::CENTER_TOP,
        &tr("Before"),
        10.0,
        c(th.text_dim),
    );
    label(
        p,
        high.center_top(),
        Align2::CENTER_TOP,
        &tr("After"),
        10.0,
        c(th.text_dim),
    );
}

fn space(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    let side = r.height();
    let room = Rect::from_center_size(r.center(), vec2(side * 1.3, side));
    p.rect_stroke(
        room,
        Rounding::same(6.0),
        Stroke::new(1.0_f32, ca(th.border, 220)),
    );
    let ctr = room.center();
    // The listener's head, nose forward.
    p.circle_filled(ctr, 10.0, c(th.text_dim));
    p.add(egui::Shape::convex_polygon(
        vec![
            ctr + vec2(-4.0, -9.0),
            ctr + vec2(0.0, -15.0),
            ctr + vec2(4.0, -9.0),
        ],
        c(th.text_dim),
        Stroke::NONE,
    ));
    // Speakers around.
    let rad = side * 0.4;
    for deg in [-30.0f32, 0.0, 30.0, -110.0, 110.0] {
        let a = (deg - 90.0).to_radians();
        let at = ctr + vec2(a.cos() * rad * 1.25, a.sin() * rad);
        p.rect_filled(
            Rect::from_center_size(at, vec2(10.0, 12.0)),
            Rounding::same(2.0),
            c(th.panel_raised),
        );
        p.rect_stroke(
            Rect::from_center_size(at, vec2(10.0, 12.0)),
            Rounding::same(2.0),
            Stroke::new(1.0_f32, c(th.text_dim)),
        );
    }
    // A track moving around the listener, with its name.
    let a = (t * 0.8) as f32;
    let at = ctr + vec2(a.cos() * rad * 0.9, a.sin() * rad * 0.7);
    p.circle_filled(at, 7.0, c(th.accent));
    label(
        p,
        at + vec2(10.0, -10.0),
        Align2::LEFT_CENTER,
        &tr("Vocals"),
        11.0,
        c(th.text),
    );
    let b = a + 2.6;
    let at2 = ctr + vec2(b.cos() * rad * 0.6, b.sin() * rad * 0.5);
    let col2 = th.track_colors.get(2).copied().unwrap_or(th.accent_alt);
    p.circle_filled(at2, 6.0, c(col2));
    label(
        p,
        at2 + vec2(10.0, -10.0),
        Align2::LEFT_CENTER,
        &tr("Drums"),
        11.0,
        c(th.text),
    );
}

fn done(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    let ctr = r.center() - vec2(0.0, 14.0);
    let grow = swing(t, 3.0) * 0.08 + 0.92;
    p.circle_filled(ctr, 46.0 * grow, ca(th.accent, 50));
    p.circle_stroke(ctr, 46.0 * grow, Stroke::new(2.0_f32, c(th.accent)));
    p.add(egui::Shape::line(
        vec![
            ctr + vec2(-20.0, 0.0),
            ctr + vec2(-6.0, 15.0),
            ctr + vec2(22.0, -16.0),
        ],
        Stroke::new(5.0_f32, c(th.accent)),
    ));
    label(
        p,
        pos2(r.center().x, r.bottom() - 10.0),
        Align2::CENTER_CENTER,
        &format!("{} > {}", tr("Help"), tr("Getting Started")),
        13.0,
        c(th.text),
    );
}

/// A button as the pictures draw one, lit when `on`.
fn button(p: &egui::Painter, r: Rect, text: &str, on: bool, th: &Theme) {
    p.rect_filled(
        r,
        Rounding::same(4.0),
        if on { c(th.accent) } else { c(th.panel_raised) },
    );
    p.rect_stroke(
        r,
        Rounding::same(4.0),
        Stroke::new(1.0_f32, ca(th.border, 220)),
    );
    label(
        p,
        r.center(),
        Align2::CENTER_CENTER,
        text,
        11.0,
        if on { th.on_accent() } else { c(th.text) },
    );
}

fn effect_window(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    // The recording, part of it selected.
    let lane = Rect::from_min_max(r.min, pos2(r.left() + r.width() * 0.55, r.bottom()));
    let f = phase(t, 6.0);
    let applied = f > 0.7;
    let (a, b) = (0.3, 0.75);
    let n = (lane.width() / 2.0) as usize;
    for k in 0..n {
        let x = k as f32 / n as f32;
        let inside = x > a && x < b;
        let squash = if inside && applied { 0.45 } else { 1.0 };
        let h = wave_at(x, 7.0) * lane.height() * 0.45 * squash;
        let px = lane.left() + x * lane.width();
        p.line_segment(
            [pos2(px, lane.center().y - h), pos2(px, lane.center().y + h)],
            Stroke::new(1.5_f32, c(th.wave_peak)),
        );
    }
    let sel = Rect::from_min_max(
        pos2(lane.left() + a * lane.width(), lane.top()),
        pos2(lane.left() + b * lane.width(), lane.bottom()),
    );
    p.rect_filled(
        sel,
        Rounding::ZERO,
        ca(th.selection, th.selection_alpha.max(50)),
    );
    // The selection plays through the effect.
    if (0.3..0.7).contains(&f) {
        let x = sel.left() + sel.width() * ((f - 0.3) / 0.4);
        p.line_segment(
            [pos2(x, lane.top()), pos2(x, lane.bottom())],
            Stroke::new(2.0_f32, c(th.playhead)),
        );
    }
    // The effect's window.
    let win = Rect::from_min_max(pos2(lane.right() + 20.0, r.top()), r.max);
    p.rect_filled(win, Rounding::same(6.0), c(th.panel));
    p.rect_stroke(
        win,
        Rounding::same(6.0),
        Stroke::new(1.0_f32, ca(th.border, 220)),
    );
    label(
        p,
        win.center_top() + vec2(0.0, 14.0),
        Align2::CENTER_CENTER,
        &tr("Compressor"),
        13.0,
        c(th.text),
    );
    for k in 0..3 {
        let x = win.left() + win.width() * (0.22 + 0.28 * k as f32);
        let turn = 0.3 + 0.4 * swing(t + k as f64, 4.0);
        knob(p, pos2(x, win.top() + 60.0), 12.0, turn, th);
    }
    let bw = (win.width() - 30.0) / 2.0;
    let apply = Rect::from_min_size(pos2(win.center().x - bw / 2.0, win.bottom() - 36.0), vec2(bw, 24.0));
    button(p, apply, &tr("Apply"), (0.7..0.8).contains(&f), th);
    let at = if f < 0.7 {
        pos2(win.left() + win.width() * 0.5, win.top() + 60.0)
    } else {
        apply.center()
    };
    pointer(p, at, th);
}

/// A MIDI clip: a block of little note bars.
fn midi_clip(p: &egui::Painter, r: Rect, col: [u8; 3], th: &Theme, seed: u32) {
    p.rect_filled(r, Rounding::same(3.0), ca(col, 60));
    p.rect_stroke(r, Rounding::same(3.0), Stroke::new(1.0_f32, ca(col, 220)));
    let n = (r.width() / 14.0).max(1.0) as u32;
    for k in 0..n {
        let pitch = ((k * 7 + seed * 3) % 9) as f32 / 9.0;
        let x = r.left() + 4.0 + k as f32 * (r.width() - 8.0) / n as f32;
        let y = r.bottom() - 6.0 - pitch * (r.height() - 12.0);
        p.rect_filled(
            Rect::from_min_size(
                pos2(x, y - 2.0),
                vec2((r.width() - 8.0) / n as f32 * 0.8, 4.0),
            ),
            Rounding::same(1.0),
            c(th.text),
        );
    }
}

fn midi_track(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    let col = th.track_colors.get(3).copied().unwrap_or(th.accent);
    let head = Rect::from_min_size(r.min + vec2(0.0, 30.0), vec2(150.0, 90.0));
    p.rect_filled(head, Rounding::same(4.0), c(th.panel_raised));
    p.rect_filled(
        Rect::from_min_size(head.min, vec2(5.0, head.height())),
        Rounding::ZERO,
        c(col),
    );
    label(
        p,
        head.min + vec2(14.0, 16.0),
        Align2::LEFT_CENTER,
        "MIDI 1",
        12.0,
        c(th.text),
    );
    let inst = Rect::from_min_size(head.min + vec2(12.0, 50.0), vec2(head.width() - 24.0, 22.0));
    let lit = phase(t, 6.0) < 0.35;
    p.rect_filled(
        inst,
        Rounding::same(3.0),
        if lit {
            ca(th.accent, 70)
        } else {
            ca(th.background, 150)
        },
    );
    label(
        p,
        inst.left_center() + vec2(6.0, 0.0),
        Align2::LEFT_CENTER,
        &format!("\u{266a} {} \u{25BE}", tr("Synth")),
        11.0,
        c(th.text),
    );
    let lane = Rect::from_min_max(
        pos2(head.right() + 8.0, head.top()),
        pos2(r.right(), head.bottom()),
    );
    p.rect_filled(lane, Rounding::same(3.0), ca(th.panel, 120));
    midi_clip(
        p,
        Rect::from_min_size(
            lane.min + vec2(10.0, 6.0),
            vec2(lane.width() * 0.35, lane.height() - 12.0),
        ),
        col,
        th,
        1,
    );
    // A double-click on empty space makes a new clip.
    let f = phase(t, 6.0);
    let spot = pos2(lane.left() + lane.width() * 0.7, lane.center().y);
    if f > 0.35 {
        let grow = ((f - 0.35) / 0.15).min(1.0);
        let clip = Rect::from_min_size(
            pos2(lane.left() + lane.width() * 0.55, lane.top() + 6.0),
            vec2(lane.width() * 0.35 * grow, lane.height() - 12.0),
        );
        midi_clip(p, clip, col, th, 4);
    } else if f > 0.25 {
        let k = (f - 0.25) / 0.1;
        p.circle_stroke(
            spot,
            6.0 + 14.0 * k,
            Stroke::new(2.0_f32, ca(th.accent, (255.0 * (1.0 - k)) as u8)),
        );
    }
    pointer(
        p,
        if f < 0.35 {
            spot
        } else {
            inst.center() + vec2(30.0, 0.0)
        },
        th,
    );
}

/// A keyboard's keys left of `r`, `rows` of them, the `lit` one pressed.
fn piano_keys(p: &egui::Painter, r: Rect, rows: usize, lit: Option<usize>, th: &Theme) {
    let h = r.height() / rows as f32;
    for k in 0..rows {
        let black = matches!(k % 12, 1 | 3 | 6 | 8 | 10);
        let row = Rect::from_min_size(
            pos2(r.left(), r.bottom() - (k + 1) as f32 * h),
            vec2(r.width(), h),
        );
        let fill = if lit == Some(k) {
            c(th.accent)
        } else if black {
            Color32::from_gray(40)
        } else {
            Color32::from_gray(235)
        };
        p.rect_filled(row.shrink2(vec2(0.0, 0.5)), Rounding::ZERO, fill);
    }
}

fn piano_roll(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    let vel_h = 34.0;
    let keys = Rect::from_min_max(r.min, pos2(r.left() + 30.0, r.bottom() - vel_h - 6.0));
    let grid = Rect::from_min_max(
        pos2(keys.right() + 2.0, r.top()),
        pos2(r.right(), keys.bottom()),
    );
    let rows = 16;
    let rh = grid.height() / rows as f32;
    p.rect_filled(grid, Rounding::ZERO, ca(th.panel, 120));
    for k in 0..=16 {
        let x = grid.left() + grid.width() * k as f32 / 16.0;
        let w = if k % 4 == 0 { 1.0_f32 } else { 0.5 };
        p.line_segment(
            [pos2(x, grid.top()), pos2(x, grid.bottom())],
            Stroke::new(w, ca(th.grid, 160)),
        );
    }
    let notes = [(0, 3, 4), (4, 3, 6), (8, 2, 9), (10, 2, 7), (12, 4, 4)];
    let f = phase(t, 6.0);
    // The last note is drawn in and stretched out.
    let shown = if f < 0.3 { 4 } else { 5 };
    let mut lit = None;
    let step = grid.width() / 16.0;
    for (k, &(at, len, row)) in notes.iter().enumerate().take(shown) {
        let len = if k == 4 {
            1.0 + (len as f32 - 1.0) * ((f - 0.3) / 0.3).clamp(0.0, 1.0)
        } else {
            len as f32
        };
        let nr = Rect::from_min_size(
            pos2(
                grid.left() + at as f32 * step + 1.0,
                grid.bottom() - (row + 1) as f32 * rh + 1.0,
            ),
            vec2(len * step - 2.0, rh - 2.0),
        );
        p.rect_filled(nr, Rounding::same(2.0), c(th.accent));
        if k == 4 {
            lit = Some(row);
            pointer(p, nr.right_center() - vec2(2.0, 0.0), th);
        }
        // Velocity below.
        let v = [0.9, 0.6, 0.75, 0.5, 0.8][k];
        let vx = nr.left() + 3.0;
        let vb = r.bottom();
        p.line_segment(
            [pos2(vx, vb), pos2(vx, vb - vel_h * v)],
            Stroke::new(3.0_f32, c(th.accent)),
        );
        p.circle_filled(pos2(vx, vb - vel_h * v), 3.0, c(th.accent));
    }
    if shown < 5 {
        pointer(
            p,
            pos2(grid.left() + 12.0 * step + 4.0, grid.bottom() - 4.5 * rh),
            th,
        );
    }
    piano_keys(p, keys, rows, lit, th);
    label(
        p,
        pos2(keys.left(), r.bottom() - vel_h / 2.0),
        Align2::LEFT_CENTER,
        &tr("Velocity"),
        9.0,
        c(th.text_dim),
    );
}

fn midi_record(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    let col = th.track_colors.get(3).copied().unwrap_or(th.accent);
    // The track, its clip filling with notes as they are played.
    let lane = Rect::from_min_size(r.min + vec2(40.0, 0.0), vec2(r.width() - 40.0, 70.0));
    p.rect_filled(lane, Rounding::same(3.0), ca(th.panel, 120));
    key(
        p,
        Rect::from_min_size(pos2(r.left(), lane.top() + 24.0), vec2(24.0, 22.0)),
        "R",
        true,
        th.arm_key(),
        th,
    );
    let f = phase(t, 8.0);
    let clip = Rect::from_min_max(
        lane.min + vec2(4.0, 6.0),
        pos2(
            lane.left() + 4.0 + (lane.width() - 8.0) * f,
            lane.bottom() - 6.0,
        ),
    );
    p.rect_filled(clip, Rounding::same(3.0), ca(th.arm_key(), 60));
    let pitches = [3, 7, 5, 9, 4, 8, 6, 10, 2, 7, 5, 9];
    let played = (f * pitches.len() as f32) as usize;
    for (k, &pi) in pitches.iter().enumerate().take(played) {
        let x = lane.left() + 8.0 + k as f32 * (lane.width() - 16.0) / pitches.len() as f32;
        let y = clip.bottom() - 4.0 - pi as f32 * (clip.height() - 8.0) / 12.0;
        p.rect_filled(
            Rect::from_min_size(pos2(x, y - 2.0), vec2(10.0, 4.0)),
            Rounding::same(1.0),
            c(col),
        );
    }
    p.line_segment(
        [
            pos2(clip.right(), lane.top() - 4.0),
            pos2(clip.right(), lane.bottom() + 4.0),
        ],
        Stroke::new(2.0_f32, c(th.playhead)),
    );
    // The keyboard being played.
    let kb = Rect::from_min_max(pos2(r.left() + 40.0, lane.bottom() + 16.0), r.max);
    let white = 21;
    let w = kb.width() / white as f32;
    let now = pitches
        .get(played.saturating_sub(1))
        .copied()
        .filter(|_| played > 0);
    for k in 0..white {
        let kr = Rect::from_min_size(
            pos2(kb.left() + k as f32 * w, kb.top()),
            vec2(w - 1.0, kb.height()),
        );
        let on = now.is_some_and(|n| (n * 2 + 1) as usize % white == k);
        p.rect_filled(
            kr,
            Rounding::same(2.0),
            if on {
                c(th.accent)
            } else {
                Color32::from_gray(235)
            },
        );
    }
    for k in 0..white - 1 {
        if matches!(k % 7, 2 | 6) {
            continue;
        }
        let kr = Rect::from_min_size(
            pos2(kb.left() + (k as f32 + 0.65) * w, kb.top()),
            vec2(w * 0.7, kb.height() * 0.6),
        );
        p.rect_filled(kr, Rounding::same(1.0), Color32::from_gray(40));
    }
}

/// The room from above with its speakers and the listener's head; its
/// centre and radius.
fn room(p: &egui::Painter, r: Rect, th: &Theme) -> (egui::Pos2, f32) {
    let side = r.height();
    let room = Rect::from_center_size(r.center(), vec2(side * 1.3, side));
    p.rect_stroke(
        room,
        Rounding::same(6.0),
        Stroke::new(1.0_f32, ca(th.border, 220)),
    );
    let ctr = room.center();
    p.circle_filled(ctr, 9.0, c(th.text_dim));
    let rad = side * 0.4;
    for deg in [-30.0f32, 0.0, 30.0, -110.0, 110.0] {
        let a = (deg - 90.0).to_radians();
        let at = ctr + vec2(a.cos() * rad * 1.25, a.sin() * rad);
        let sr = Rect::from_center_size(at, vec2(10.0, 12.0));
        p.rect_filled(sr, Rounding::same(2.0), c(th.panel_raised));
        p.rect_stroke(
            sr,
            Rounding::same(2.0),
            Stroke::new(1.0_f32, c(th.text_dim)),
        );
    }
    (ctr, rad)
}

fn space_place(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    let (ctr, rad) = room(p, r, th);
    // A stereo track: a diamond with L and R either side, dragged round
    // and widened.
    let a = (-90.0f32 + 50.0 * (swing(t, 7.0) - 0.5)).to_radians();
    let at = ctr + vec2(a.cos() * rad * 0.75, a.sin() * rad * 0.75);
    let width = 14.0 + 34.0 * swing(t, 3.0);
    let d = 7.0;
    p.add(egui::Shape::convex_polygon(
        vec![
            at + vec2(0.0, -d),
            at + vec2(d, 0.0),
            at + vec2(0.0, d),
            at + vec2(-d, 0.0),
        ],
        c(th.accent),
        Stroke::NONE,
    ));
    for (side, name) in [(-1.0f32, "L"), (1.0, "R")] {
        let q = at + vec2(side * width, 0.0);
        p.line_segment([at, q], Stroke::new(1.0_f32, ca(th.accent, 160)));
        p.circle_filled(q, 8.0, c(th.accent));
        label(p, q, Align2::CENTER_CENTER, name, 10.0, th.on_accent());
    }
    label(
        p,
        at + vec2(0.0, 20.0),
        Align2::CENTER_CENTER,
        &tr("Vocals"),
        11.0,
        c(th.text),
    );
    pointer(p, at, th);
    // A mono track rising and falling (the wheel).
    let h = swing(t, 4.0);
    let m = ctr + vec2(rad * 0.7, rad * 0.4);
    let col = th.track_colors.get(2).copied().unwrap_or(th.accent_alt);
    p.circle_filled(m, 6.0 + 4.0 * h, c(col));
    label(
        p,
        m + vec2(14.0, 0.0),
        Align2::LEFT_CENTER,
        &tr("Drums"),
        11.0,
        c(th.text),
    );
}

fn space_listen(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    let pick = (phase(t, 6.0) * 3.0) as usize;
    let w = r.width() / 3.0;
    let names = [tr("Stereo"), tr("Headphones"), tr("Speakers")];
    for (k, name) in names.iter().enumerate() {
        let cell = Rect::from_min_size(
            pos2(r.left() + k as f32 * w, r.top()),
            vec2(w - 10.0, r.height()),
        );
        let on = k == pick;
        p.rect_filled(
            cell,
            Rounding::same(6.0),
            if on {
                ca(th.accent, 50)
            } else {
                c(th.panel_raised)
            },
        );
        p.rect_stroke(
            cell,
            Rounding::same(6.0),
            Stroke::new(
                if on { 2.0_f32 } else { 1.0 },
                if on { c(th.accent) } else { ca(th.border, 200) },
            ),
        );
        let m = cell.center() - vec2(0.0, 12.0);
        let ink = if on { c(th.accent) } else { c(th.text_dim) };
        let s = Stroke::new(2.0_f32, ink);
        match k {
            0 => {
                for dx in [-26.0, 26.0] {
                    p.rect_stroke(
                        Rect::from_center_size(m + vec2(dx, 0.0), vec2(18.0, 28.0)),
                        Rounding::same(2.0),
                        s,
                    );
                    p.circle_stroke(m + vec2(dx, 4.0), 5.0, s);
                }
            }
            1 => {
                let pts: Vec<_> = (0..=16)
                    .map(|j| {
                        let a = std::f32::consts::PI * (1.0 + j as f32 / 16.0);
                        m + vec2(22.0 * a.cos(), 4.0 + 24.0 * a.sin())
                    })
                    .collect();
                p.add(egui::Shape::line(pts, s));
                for dx in [-26.0, 18.0] {
                    p.rect_filled(
                        Rect::from_min_size(m + vec2(dx, 0.0), vec2(8.0, 16.0)),
                        Rounding::same(2.0),
                        ink,
                    );
                }
            }
            _ => {
                for j in 0..7 {
                    let a = std::f32::consts::TAU * j as f32 / 7.0;
                    p.rect_stroke(
                        Rect::from_center_size(
                            m + vec2(a.cos() * 26.0, a.sin() * 20.0),
                            vec2(8.0, 9.0),
                        ),
                        Rounding::same(1.0),
                        s,
                    );
                }
                p.circle_filled(m, 5.0, ink);
            }
        }
        label(
            p,
            cell.center_bottom() - vec2(0.0, 18.0),
            Align2::CENTER_CENTER,
            name,
            12.0,
            c(th.text),
        );
    }
}

fn stems(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    let mix = Rect::from_min_size(
        r.min + vec2(0.0, r.height() * 0.3),
        vec2(r.width() * 0.3, r.height() * 0.4),
    );
    draw_wave(p, mix, c(th.wave_peak), 2.0);
    label(
        p,
        mix.center_top() - vec2(0.0, 6.0),
        Align2::CENTER_BOTTOM,
        &tr("Mix"),
        11.0,
        c(th.text_dim),
    );
    let names = [tr("Vocals"), tr("Drums"), tr("Bass"), tr("Other")];
    let f = phase(t, 6.0);
    let left = mix.right() + 50.0;
    let h = r.height() / 4.0;
    for (k, name) in names.iter().enumerate() {
        let row = Rect::from_min_max(
            pos2(left, r.top() + k as f32 * h + 3.0),
            pos2(r.right(), r.top() + (k + 1) as f32 * h - 3.0),
        );
        let col = th.track_colors.get(k).copied().unwrap_or(th.accent);
        // Each stem comes out in turn.
        let grow = ((f * 1.6 - k as f32 * 0.2) / 0.4).clamp(0.0, 1.0);
        p.line_segment(
            [mix.right_center() + vec2(6.0, 0.0), row.left_center()],
            Stroke::new(1.0_f32, ca(col, (200.0 * grow) as u8)),
        );
        p.rect_filled(row, Rounding::same(3.0), ca(col, (60.0 * grow) as u8));
        let wave = Rect::from_min_max(
            row.min + vec2(64.0, 2.0),
            pos2(
                row.left() + 64.0 + (row.width() - 66.0) * grow,
                row.bottom() - 2.0,
            ),
        );
        if wave.width() > 2.0 {
            draw_wave(p, wave, c(col), 3.0 + k as f32 * 2.3);
        }
        label(
            p,
            row.left_center() + vec2(6.0, 0.0),
            Align2::LEFT_CENTER,
            name,
            11.0,
            c(th.text),
        );
    }
}

fn stem_tracks(p: &egui::Painter, r: Rect, th: &Theme, t: f64) {
    let f = phase(t, 6.0);
    let names = [
        tr("Song"),
        tr("Vocals"),
        tr("Drums"),
        tr("Bass"),
        tr("Other"),
    ];
    let h = r.height() / names.len() as f32;
    let head_w = 100.0;
    for (k, name) in names.iter().enumerate() {
        // The new tracks slide in under the clip's track.
        let show = if k == 0 {
            1.0
        } else {
            ((f * 1.8 - k as f32 * 0.18) / 0.3).clamp(0.0, 1.0)
        };
        if show <= 0.0 {
            continue;
        }
        let y = r.top() + k as f32 * h;
        let col = th.track_colors.get(k).copied().unwrap_or(th.accent);
        let alpha = (255.0 * show) as u8;
        let head = Rect::from_min_size(
            pos2(r.left() - (1.0 - show) * 40.0, y + 2.0),
            vec2(head_w - 6.0, h - 4.0),
        );
        p.rect_filled(head, Rounding::same(3.0), ca(th.panel_raised, alpha));
        p.rect_filled(
            Rect::from_min_size(head.min, vec2(4.0, head.height())),
            Rounding::ZERO,
            ca(col, alpha),
        );
        label(
            p,
            head.left_center() + vec2(10.0, 0.0),
            Align2::LEFT_CENTER,
            name,
            11.0,
            ca(th.text, alpha),
        );
        let clip = Rect::from_min_size(
            pos2(r.left() + head_w + 20.0, y + 3.0),
            vec2((r.width() - head_w - 40.0) * show, h - 6.0),
        );
        if clip.width() > 4.0 {
            draw_clip(p, clip, col, "", th, k as f32 * 2.1);
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_first_page_of_the_tour_offers_the_themes() {
        use crate::feature_tests::Ui;
        let mut st = State::new();
        st.guide.start_tour();
        let mut ui = Ui::new(1280.0, 800.0);
        for _ in 0..3 {
            ui.frame(vec![], |ctx| window(ctx, &mut st));
        }
        let pick = ui.find("Pick a theme:").expect("the theme picker is on page one");
        let next = ui.find("Next").unwrap();
        assert!(pick.y + 30.0 < next.y, "clear of the buttons: {pick:?} {next:?}");
        // Opening the list and choosing a visible theme shows it at once.
        let other = st
            .themes
            .iter()
            .find(|t| !t.hidden && t.name != st.theme_base.name)
            .map(|t| t.name.clone())
            .unwrap();
        let combo = ui.find(&st.theme_base.name.clone()).unwrap();
        for ev in [egui::Event::PointerMoved(combo), Ui::press(combo, true), Ui::press(combo, false)] {
            ui.frame(vec![ev], |ctx| window(ctx, &mut st));
        }
        ui.frame(vec![], |ctx| window(ctx, &mut st));
        assert!(!ui.texts().iter().any(|t| st.themes.iter().any(|th| th.hidden && *t == th.name)), "no secret themes");
        let at = ui.find(&other).expect("the list shows the themes");
        for ev in [egui::Event::PointerMoved(at), Ui::press(at, true), Ui::press(at, false)] {
            ui.frame(vec![ev], |ctx| window(ctx, &mut st));
        }
        assert_eq!(st.theme_base.name, other);
        // Page two has no picker.
        st.guide.page = 1;
        ui.frame(vec![], |ctx| window(ctx, &mut st));
        ui.frame(vec![], |ctx| window(ctx, &mut st));
        assert!(ui.find("Pick a theme:").is_none());
    }
    use super::*;

    #[test]
    fn every_topic_has_words_and_steps_and_the_tour_ends_on_done() {
        for s in SECTIONS {
            assert!(!s.topics.is_empty(), "{}", s.title);
            for tp in s.topics {
                assert!(!tp.intro.is_empty() && !tp.steps.is_empty(), "{}", tp.title);
            }
        }
        assert_eq!(tour_page(tour_len() - 1).scene, Scene::Done);
        for k in 0..tour_len() {
            let _ = tour_page(k);
        }
    }

    #[test]
    fn every_picture_draws_at_any_time_without_panicking() {
        let ctx = egui::Context::default();
        let th = Theme::default();
        let _ = ctx.run(Default::default(), |ctx| {
            let p = ctx.layer_painter(egui::LayerId::background());
            for s in [
                Scene::Welcome,
                Scene::Waveform,
                Scene::Multitrack,
                Scene::TrackKeys,
                Scene::Headers,
                Scene::Record,
                Scene::Effects,
                Scene::Space,
                Scene::Done,
                Scene::Layers,
                Scene::EffectWindow,
                Scene::MidiTrack,
                Scene::PianoRoll,
                Scene::MidiRecord,
                Scene::SpacePlace,
                Scene::SpaceListen,
                Scene::Stems,
                Scene::StemTracks,
                Scene::Envelope,
            ] {
                for t in [0.0, 0.7, 2.9, 100.3] {
                    draw_scene(
                        &p,
                        Rect::from_min_size(pos2(0.0, 0.0), vec2(580.0, 200.0)),
                        s,
                        &th,
                        t,
                    );
                }
            }
        });
    }
}
