// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Closing the app with unsaved work: each unsaved audio file and session
//! in turn asks "Save changes to '...' before closing?" with Yes, Yes To
//! All, No, No To All and Cancel. Yes saves it (through Save As first when
//! it needs a name or a format) and waits until the save has finished;
//! the app closes once every one has been answered and saved. Last, with
//! AI Stems still separating or downloading, it asks whether to stop that.

use egui::{Align2, RichText};

use crate::i18n::tr;
use crate::state::{DocId, Mode, State};
use crate::theme::c;

/// Something with unsaved changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Doc(DocId),
    /// A session, in front or set aside, by its key. (The key follows a
    /// session when it comes to the front to be saved, so it still names
    /// the same session afterwards.)
    Session(u64),
}

/// The close in progress.
pub struct QuitFlow {
    queue: Vec<Item>,
    /// Being saved: waiting for its Save As or its save to finish.
    waiting: Option<Item>,
    /// Yes To All was chosen.
    yes_all: bool,
    /// A long edit was still being applied.
    edit: bool,
    /// The unsaved work is seen to.
    saved: bool,
    /// Close Anyway: AI Stems was told to stop, then.
    stopping: Option<std::time::Instant>,
    /// The AI results nobody saved may go.
    results: bool,
}

/// How a frame of the close went.
pub enum Outcome {
    Asking,
    Cancelled,
    Done,
}

fn unsaved(st: &State) -> Vec<Item> {
    let mut v: Vec<Item> = st
        .docs
        .iter()
        .filter(|d| d.dirty)
        .map(|d| Item::Doc(d.id))
        .collect();
    if st.session_dirty && !st.front_is_blank() {
        v.push(Item::Session(st.sessions.key));
    }
    v.extend(
        st.sessions
            .parked
            .iter()
            .filter(|p| p.dirty)
            .map(|p| Item::Session(p.key)),
    );
    v
}

/// Session `k` is the one in front.
fn in_front(st: &State, k: u64) -> bool {
    st.sessions.key == k
}

fn name(st: &State, it: Item) -> String {
    match it {
        Item::Doc(id) => st
            .docs
            .iter()
            .find(|d| d.id == id)
            .map_or("an audio file".into(), |d| d.name.clone()),
        Item::Session(k) if in_front(st, k) => st.session.name.clone(),
        Item::Session(k) => st
            .sessions
            .parked
            .iter()
            .find(|p| p.key == k)
            .map_or("a session".into(), |p| p.session.name.clone()),
    }
}

/// Still unsaved?
fn still_unsaved(st: &State, it: Item) -> bool {
    match it {
        Item::Doc(id) => st.docs.iter().any(|d| d.id == id && d.dirty),
        Item::Session(k) if in_front(st, k) => st.session_dirty,
        Item::Session(k) => st.sessions.parked.iter().any(|p| p.key == k && p.dirty),
    }
}

/// Starts saving `it`. True: saved already (nothing to wait for).
fn save(st: &mut State, it: Item) -> bool {
    match it {
        Item::Doc(id) => {
            st.current = Some(id);
            st.mode = Mode::Waveform;
            crate::export::save_in_place(st);
            false
        }
        Item::Session(k) => {
            // A set-aside one comes to the front, then saves as the front one.
            if !in_front(st, k) {
                if let Some(i) = st.sessions.parked.iter().position(|p| p.key == k) {
                    st.switch_session(i);
                }
            }
            st.mode = Mode::Multitrack;
            st.save_front(false)
        }
    }
}

/// A save under way: a Save As open, or a save job running (an audio
/// file's save is written in the background as the export job).
fn busy(st: &State) -> bool {
    st.export.open || st.export.job.is_some() || st.session_save.is_some() || !st.jobs.is_empty()
}

impl QuitFlow {
    /// None when nothing is unsaved or running.
    pub fn start(st: &State) -> Option<QuitFlow> {
        let queue = unsaved(st);
        let busy = st.edit_job.is_some()
            || st.sync_rec.running()
            || st.separation.active()
            || !crate::ai_results::unsaved(st).is_empty();
        (!queue.is_empty() || busy).then_some(QuitFlow {
            queue,
            waiting: None,
            yes_all: false,
            edit: false,
            saved: false,
            stopping: None,
            results: false,
        })
    }
}

/// Runs the close each frame: asks about the next unsaved item, or waits
/// for the save of the last one.
pub fn run(ctx: &egui::Context, st: &mut State, flow: &mut QuitFlow) -> Outcome {
    if !flow.saved {
        match step(st, flow, |st, it, more| ask(ctx, st, it, more)) {
            Outcome::Done => flow.saved = true,
            other => return other,
        }
    }
    if let Outcome::Done = stems(st, flow, |st| ask_stems(ctx, st)) {
        return results(st, flow, |st| ask_results(ctx, st));
    }
    Outcome::Asking
}

/// What to do with the AI results nobody saved.
#[derive(Clone, Copy, PartialEq)]
enum Keep {
    Save,
    Delete,
    Cancel,
}

/// The last question: results still only in AudiForm 2's own folder are
/// deleted with it.
fn results(st: &mut State, flow: &mut QuitFlow, ask: impl FnOnce(&State) -> Option<Keep>) -> Outcome {
    if flow.results || crate::ai_results::unsaved(st).is_empty() {
        return Outcome::Done;
    }
    match ask(st) {
        Some(Keep::Cancel) => return Outcome::Cancelled,
        Some(Keep::Delete) => flow.results = true,
        // (Cancelled or failed: asked again.)
        Some(Keep::Save) => flow.results = crate::ai_results::save_all(st),
        None => return Outcome::Asking,
    }
    if flow.results {
        Outcome::Done
    } else {
        Outcome::Asking
    }
}

fn ask_results(ctx: &egui::Context, st: &State) -> Option<Keep> {
    let n = crate::ai_results::unsaved(st).len();
    let text = match n {
        1 => tr("1 AI Stems result isn't saved. It is deleted when AudiForm 2 closes.").to_string(),
        _ => tr!("{0} AI Stems results aren't saved. They are deleted when AudiForm 2 closes.", n),
    };
    let mut answer = None;
    question(ctx, st, &text, |ui, th| {
        let b = |t: &str| egui::Button::new(tr(t)).min_size(egui::vec2(84.0, 26.0));
        if ui.add(main_button(th, tr("Save All..."))).clicked() {
            answer = Some(Keep::Save);
        }
        if ui.add(b("Delete")).clicked() {
            answer = Some(Keep::Delete);
        }
        if ui.add(b("Cancel")).clicked() {
            answer = Some(Keep::Cancel);
        }
    });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        answer = answer.or(Some(Keep::Cancel));
    }
    answer
}

/// How long closing waits for AI Stems to stop (it takes a moment to put
/// away what it was writing).
const STOPPING: std::time::Duration = std::time::Duration::from_secs(5);

/// One frame of closing with AI Stems at work: `ask` puts the question
/// (None while it is unanswered, true to close anyway). Finished
/// meanwhile, there is nothing to ask.
fn stems(st: &mut State, flow: &mut QuitFlow, ask: impl FnOnce(&State) -> Option<bool>) -> Outcome {
    if !st.separation.active() || flow.stopping.is_some_and(|t| t.elapsed() > STOPPING) {
        return Outcome::Done;
    }
    if flow.stopping.is_none() {
        match ask(st) {
            Some(false) => return Outcome::Cancelled,
            Some(true) => {
                st.separation.cancel_all();
                flow.stopping = Some(std::time::Instant::now());
            }
            None => {}
        }
    }
    Outcome::Asking
}

fn ask_stems(ctx: &egui::Context, st: &State) -> Option<bool> {
    let n = st.separation.unfinished();
    let text = match n {
        0 => tr("AI Stems is still downloading. Close anyway? The download starts again next time.").to_string(),
        1 => tr("AI Stems is still separating a file. Close anyway? It won't be finished.").to_string(),
        _ => tr!("AI Stems still has {0} files to finish. Close anyway? They won't be separated.", n),
    };
    let mut answer = None;
    question(ctx, st, &text, |ui, th| {
        let b = egui::Button::new(tr("Close Anyway")).min_size(egui::vec2(84.0, 26.0));
        if ui.add(main_button(th, tr("Keep Open"))).clicked() {
            answer = Some(false);
        }
        if ui.add(b).clicked() {
            answer = Some(true);
        }
    });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape) || i.key_pressed(egui::Key::Enter)) {
        answer = answer.or(Some(false));
    }
    answer
}

/// A question in the middle of the dimmed window, with its `buttons`.
fn question(
    ctx: &egui::Context,
    st: &State,
    text: &str,
    buttons: impl FnOnce(&mut egui::Ui, &crate::theme::Theme),
) {
    let th = &st.theme;
    egui::Area::new(egui::Id::new("af2-quit-dim"))
        .order(egui::Order::Foreground)
        .fixed_pos(egui::Pos2::ZERO)
        .show(ctx, |ui| {
            let r = ctx.screen_rect();
            ui.painter()
                .rect_filled(r, 0.0, egui::Color32::from_black_alpha(110));
            ui.allocate_rect(r, egui::Sense::click());
        });
    egui::Window::new("AudiForm 2")
        .id(egui::Id::new("af2-quit-ask"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("⚠").size(26.0).color(c(th.meter_mid)));
                ui.add_space(8.0);
                ui.label(text);
            });
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                buttons(ui, th);
            });
            ui.add_space(4.0);
        });
}

/// One frame of the close, with `ask` putting the question (None while
/// it is still unanswered).
fn step(
    st: &mut State,
    flow: &mut QuitFlow,
    ask: impl FnOnce(&State, Item, bool) -> Option<Answer>,
) -> Outcome {
    // A long edit lands (or is cancelled) first; its file is then unsaved.
    if st.edit_job.is_some() || st.sync_rec.running() {
        flow.edit = true;
        return Outcome::Asking;
    }
    if std::mem::take(&mut flow.edit) {
        flow.queue = unsaved(st);
    }
    if let Some(it) = flow.waiting {
        if busy(st) {
            return Outcome::Asking;
        }
        flow.waiting = None;
        if still_unsaved(st, it) {
            // Its Save As was cancelled, or the save failed: stay open.
            return Outcome::Cancelled;
        }
    }
    // Answered or saved elsewhere meanwhile: skip it.
    while flow.queue.first().is_some_and(|it| !still_unsaved(st, *it)) {
        flow.queue.remove(0);
    }
    let Some(&it) = flow.queue.first() else {
        return Outcome::Done;
    };
    let answer = if flow.yes_all {
        Some(Answer::Yes)
    } else {
        ask(st, it, flow.queue.len() > 1)
    };
    match answer {
        None => Outcome::Asking,
        Some(Answer::Cancel) => Outcome::Cancelled,
        Some(Answer::NoAll) => Outcome::Done,
        Some(Answer::No) => {
            flow.queue.remove(0);
            Outcome::Asking
        }
        Some(a @ (Answer::Yes | Answer::YesAll)) => {
            if a == Answer::YesAll {
                flow.yes_all = true;
            }
            flow.queue.remove(0);
            if !save(st, it) {
                flow.waiting = Some(it);
            } else if still_unsaved(st, it) {
                return Outcome::Cancelled;
            }
            Outcome::Asking
        }
    }
}

/// A dialog's main button (OK, Yes): filled with the theme's accent, its
/// text in the colour that reads on it.
pub fn main_button(th: &crate::theme::Theme, text: &str) -> egui::Button<'static> {
    let [r, g, b] = th.accent;
    let light = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32 > 140.0;
    let ink = if light {
        egui::Color32::from_gray(20)
    } else {
        egui::Color32::WHITE
    };
    egui::Button::new(RichText::new(text.to_string()).color(ink).strong())
        .fill(c(th.accent))
        .min_size(egui::vec2(86.0, 26.0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Yes,
    YesAll,
    No,
    NoAll,
    Cancel,
}

/// The question for one item.
fn ask(ctx: &egui::Context, st: &State, it: Item, more: bool) -> Option<Answer> {
    let mut answer = None;
    let text = tr!("Save changes to '{0}' before closing?", name(st, it));
    question(ctx, st, &text, |ui, th| {
        let b = |ui: &mut egui::Ui, t: &str, main: bool| {
            if main {
                ui.add(main_button(th, t)).clicked()
            } else {
                ui.add(egui::Button::new(t).min_size(egui::vec2(84.0, 26.0)))
                    .clicked()
            }
        };
        if b(ui, tr("Yes"), true) {
            answer = Some(Answer::Yes);
        }
        if more && b(ui, tr("Yes To All"), false) {
            answer = Some(Answer::YesAll);
        }
        if b(ui, tr("No"), false) {
            answer = Some(Answer::No);
        }
        if more && b(ui, tr("No To All"), false) {
            answer = Some(Answer::NoAll);
        }
        if b(ui, tr("Cancel"), false) {
            answer = Some(Answer::Cancel);
        }
    });
    if answer.is_none() {
        ctx.input(|i| {
            if i.key_pressed(egui::Key::Enter) {
                answer = Some(Answer::Yes);
            } else if i.key_pressed(egui::Key::Escape) {
                answer = Some(Answer::Cancel);
            }
        });
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unsaved_work_is_asked_about() {
        let mut st = State::new();
        assert!(
            QuitFlow::start(&st).is_none(),
            "nothing open: closes straight away"
        );
        let id = st.add_doc(
            "take.wav".into(),
            None,
            af2_core::AudioBuffer::new(48_000, 1, 48_000),
        );
        assert!(
            QuitFlow::start(&st).is_none(),
            "an unchanged file is not asked about"
        );
        st.docs.iter_mut().find(|d| d.id == id).unwrap().dirty = true;
        let flow = QuitFlow::start(&st).expect("an edited file is asked about");
        assert_eq!(flow.queue, vec![Item::Doc(id)]);
        assert_eq!(name(&st, Item::Doc(id)), "take.wav");
    }

    use af2_core::AudioBuffer;

    #[test]
    fn a_running_queue_is_asked_about_last_and_stopped() {
        let mut st = State::new();
        st.separation.queue_for_picture(&st.sep_dirs.clone());
        let mut flow = QuitFlow::start(&st).expect("asked about");
        assert_eq!(st.separation.unfinished(), 3);
        assert!(matches!(stems(&mut st, &mut flow, |_| None), Outcome::Asking));
        assert!(matches!(stems(&mut st, &mut flow, |_| Some(false)), Outcome::Cancelled));
        assert_eq!(st.separation.unfinished(), 3, "kept open: nothing is stopped");
        assert!(matches!(stems(&mut st, &mut flow, |_| Some(true)), Outcome::Asking));
        assert_eq!(st.separation.unfinished(), 1, "the running one is stopping");
        // Not asked again; once it is over, the app closes.
        assert!(matches!(stems(&mut st, &mut flow, |_| panic!()), Outcome::Asking));
        st.separation.job = None;
        assert!(matches!(stems(&mut st, &mut flow, |_| panic!()), Outcome::Done));
        assert!(QuitFlow::start(&st).is_none());
    }

    /// A folder of its own for one test's files (under the temp folder).
    fn folder(test: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join("af2-quit-tests").join(test);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn marker(name: &str, time: f64) -> af2_core::session::Marker {
        af2_core::session::Marker {
            name: name.into(),
            time,
            length: 0.0,
            kind: Default::default(),
            ext_id: None,
        }
    }

    fn wav(path: &std::path::Path, buf: &AudioBuffer) {
        let opts = af2_io::export::Options {
            container: af2_io::export::Container::Wav,
            format: af2_io::export::SampleFormat::I16,
            dither: false,
            ..Default::default()
        };
        af2_io::export::export_buffer(path, buf, &opts, &Default::default()).unwrap();
    }

    /// A state with `n` edited, never saved files, a front session and a
    /// set-aside one, both with unsaved changes.
    fn busy_state(n: usize) -> (State, Vec<DocId>, u64, u64) {
        let mut st = State::new();
        st.prefs.ask_before_save = false;
        let mut docs = Vec::new();
        for i in 0..n {
            let id = st.add_doc(format!("f{i}.wav"), None, AudioBuffer::new(8_000, 1, 800));
            st.docs.iter_mut().find(|d| d.id == id).unwrap().dirty = true;
            docs.push(id);
        }
        st.session.name = "Parked".into();
        st.session.markers.push(marker("a", 1.0));
        st.session_dirty = true;
        let parked = st.sessions.key;
        st.park_front();
        st.session.name = "Front".into();
        st.session.markers.push(marker("b", 1.0));
        st.session_dirty = true;
        let front = st.sessions.key;
        (st, docs, front, parked)
    }

    /// Runs frames, giving the scripted answers in turn whenever asked,
    /// until the close finishes or `frames` run out.
    fn drive(
        st: &mut State,
        flow: &mut QuitFlow,
        answers: &[Answer],
        frames: usize,
    ) -> (Outcome, Vec<Item>) {
        let mut asked = Vec::new();
        let ctx = egui::Context::default();
        for _ in 0..frames {
            crate::export::poll(st, &ctx);
            let out = step(st, flow, |_, it, _| {
                let a = answers.get(asked.len()).copied();
                asked.push(it);
                a
            });
            match out {
                Outcome::Asking => std::thread::sleep(std::time::Duration::from_millis(5)),
                o => return (o, asked),
            }
        }
        (Outcome::Asking, asked)
    }

    #[test]
    fn every_unsaved_file_and_session_is_asked_about_in_turn() {
        let (st, docs, front, parked) = busy_state(2);
        let flow = QuitFlow::start(&st).unwrap();
        assert_eq!(
            flow.queue,
            vec![
                Item::Doc(docs[0]),
                Item::Doc(docs[1]),
                Item::Session(front),
                Item::Session(parked)
            ]
        );
        assert_eq!(name(&st, Item::Session(front)), "Front");
        assert_eq!(name(&st, Item::Session(parked)), "Parked");
    }

    #[test]
    fn no_answers_each_and_no_to_all_closes_at_once() {
        let (mut st, _, _, _) = busy_state(2);
        let mut flow = QuitFlow::start(&st).unwrap();
        let (out, asked) = drive(&mut st, &mut flow, &[Answer::No; 4], 20);
        assert!(matches!(out, Outcome::Done));
        assert_eq!(asked.len(), 4, "one question each");
        assert!(st.docs.iter().all(|d| d.dirty), "nothing was saved");

        let (mut st, _, _, _) = busy_state(2);
        let mut flow = QuitFlow::start(&st).unwrap();
        let (out, asked) = drive(&mut st, &mut flow, &[Answer::No, Answer::NoAll], 20);
        assert!(matches!(out, Outcome::Done));
        assert_eq!(asked.len(), 2);
    }

    #[test]
    fn cancel_stops_the_close_anywhere_in_the_list() {
        let (mut st, _, _, _) = busy_state(2);
        let mut flow = QuitFlow::start(&st).unwrap();
        let (out, asked) = drive(&mut st, &mut flow, &[Answer::No, Answer::Cancel], 20);
        assert!(matches!(out, Outcome::Cancelled));
        assert_eq!(asked.len(), 2);
    }

    #[test]
    fn unanswered_keeps_asking() {
        let (mut st, _, _, _) = busy_state(1);
        let mut flow = QuitFlow::start(&st).unwrap();
        let (out, asked) = drive(&mut st, &mut flow, &[], 5);
        assert!(matches!(out, Outcome::Asking));
        assert_eq!(asked.len(), 5, "the question stays up");
    }

    #[test]
    fn yes_on_a_file_waits_for_its_save_then_carries_on() {
        let dir = folder("yes-file");
        let path = dir.join("take.wav");
        let buf = AudioBuffer::new(48_000, 2, 48_000 * 20);
        wav(&path, &buf);
        let mut st = State::new();
        st.prefs.ask_before_save = false;
        let id = st.add_doc("take.wav".into(), Some(path.clone()), buf);
        st.docs.iter_mut().find(|d| d.id == id).unwrap().dirty = true;
        let mut flow = QuitFlow::start(&st).unwrap();
        // The save runs in the background: the close waits for it (it used
        // to give up at once, the file still unsaved while being written).
        let out = step(&mut st, &mut flow, |_, _, _| Some(Answer::Yes));
        assert!(matches!(out, Outcome::Asking));
        assert!(st.export.job.is_some(), "the save is writing");
        let out = step(&mut st, &mut flow, |_, _, _| {
            panic!("asked again while saving")
        });
        assert!(matches!(out, Outcome::Asking), "waits for the save");
        let (out, asked) = drive(&mut st, &mut flow, &[], 4000);
        assert!(asked.is_empty());
        assert!(
            matches!(out, Outcome::Done),
            "closes once the file is saved"
        );
        assert!(!st.docs.iter().find(|d| d.id == id).unwrap().dirty);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn yes_on_a_never_saved_file_opens_save_as_and_cancelling_it_stays_open() {
        let (mut st, _, _, _) = busy_state(1);
        let mut flow = QuitFlow::start(&st).unwrap();
        let (out, _) = drive(&mut st, &mut flow, &[Answer::Yes], 3);
        assert!(matches!(out, Outcome::Asking));
        assert!(st.export.open, "Save As asks for a name and format");
        // Save As cancelled: the app stays open.
        st.export.open = false;
        let (out, _) = drive(&mut st, &mut flow, &[], 3);
        assert!(matches!(out, Outcome::Cancelled));
    }

    #[test]
    fn a_set_aside_session_whose_save_as_is_cancelled_keeps_the_app_open() {
        let (mut st, _, front, parked) = busy_state(0);
        let mut flow = QuitFlow::start(&st).unwrap();
        // No for the session in front, Yes for the one set aside: it comes
        // to the front and its Save As opens.
        let (out, asked) = drive(&mut st, &mut flow, &[Answer::No, Answer::Yes], 3);
        assert!(matches!(out, Outcome::Asking));
        assert_eq!(asked, vec![Item::Session(front), Item::Session(parked)]);
        assert_eq!(st.sessions.key, parked);
        assert!(st.session_save.is_some());
        // Cancelled: still unsaved, so the close stops (it used to close,
        // taking the session for saved once it had left the set-aside list).
        st.session_save = None;
        let (out, _) = drive(&mut st, &mut flow, &[], 3);
        assert!(matches!(out, Outcome::Cancelled));
        assert!(st.session_dirty);
    }

    #[test]
    fn yes_to_all_saves_every_one_without_asking_again() {
        let dir = folder("yes-all");
        let mut st = State::new();
        st.prefs.ask_before_save = false;
        st.prefs.backups = false;
        for i in 0..3 {
            let path = dir.join(format!("t{i}.wav"));
            let buf = AudioBuffer::new(8_000, 1, 4_000);
            wav(&path, &buf);
            let id = st.add_doc(format!("t{i}.wav"), Some(path), buf);
            st.docs.iter_mut().find(|d| d.id == id).unwrap().dirty = true;
        }
        // A saved session in front, edited since.
        let spath = dir.join("s.af2");
        st.session.markers.push(marker("m", 0.5));
        st.save_session_to(spath.clone());
        assert!(!st.session_dirty);
        st.session.markers[0].time = 0.75;
        st.session_dirty = true;
        let mut flow = QuitFlow::start(&st).unwrap();
        let (out, asked) = drive(&mut st, &mut flow, &[Answer::YesAll], 4000);
        assert!(matches!(out, Outcome::Done));
        assert_eq!(asked.len(), 1, "asked once");
        assert!(st.docs.iter().all(|d| !d.dirty));
        assert!(!st.session_dirty);
        let saved =
            af2_core::Session::from_json(&std::fs::read_to_string(&spath).unwrap()).unwrap();
        assert_eq!(saved.markers[0].time, 0.75);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
