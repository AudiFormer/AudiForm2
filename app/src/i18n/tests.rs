// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The language layer's tests, and the catalogs' checks:
//!
//! - `lang/en.lang` (the template translators start from) must list every
//!   English text the code asks for; regenerate it after changing text
//!   with `cargo test -p audiform2 write_template -- --ignored`.
//! - `catalog_report` prints, per language, how many entries still match
//!   the code's text, and which are stale (their English is no longer in
//!   the code). A report, not a failure: stale entries fall back to
//!   English and do no harm.

use super::*;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn app_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Every Rust file under `dir`.
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// The app's sources, but not this module's own.
fn source_texts() -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    sources(&app_dir().join("src"), &mut files);
    files.sort();
    files
        .into_iter()
        .filter(|f| {
            !(f.ends_with("i18n.rs")
                || f.ends_with("tests.rs") && f.parent().unwrap().ends_with("i18n"))
        })
        .map(|f| {
            let t = std::fs::read_to_string(&f).unwrap();
            (f, t)
        })
        .collect()
}

/// Reads the Rust string literal at the start of `s` (just after the
/// opening quote): its text, or None if it does not close.
fn literal(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(ch) = it.next() {
        match ch {
            '"' => return Some(out),
            '\\' => match it.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                '0' => out.push('\0'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '\'' => out.push('\''),
                'u' => {
                    let mut hex = String::new();
                    it.next(); // {
                    for c in it.by_ref() {
                        if c == '}' {
                            break;
                        }
                        hex.push(c);
                    }
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                '\n' | '\r' => {
                    while it.peek().is_some_and(|c| c.is_whitespace()) {
                        it.next();
                    }
                }
                other => {
                    out.push('\\');
                    out.push(other);
                }
            },
            c => out.push(c),
        }
    }
    None
}

/// Calls whose string literal is translated: (the call's opening, how
/// many arguments come before the literal, the files it applies in: a
/// part of their path, or "" for all). Besides `tr`, `tr!` and `mark`
/// these are helpers that translate a text argument themselves: Settings'
/// `group` and `note`, the effect windows' dials and plates, and the
/// undo steps' names, which the Edit menu and History translate.
const CALLS: [(&str, usize, &str); 35] = [
    ("tr(", 0, ""),
    ("tr!(", 0, ""),
    ("mark(", 0, ""),
    ("group(", 2, "settings.rs"),
    ("note(", 2, "settings.rs"),
    ("note(", 2, "shortcuts_ui.rs"),
    ("commit_session(", 0, ""),
    ("commit_live(", 0, ""),
    ("live_commit(", 2, ""),
    (".knob(", 3, "fx_windows"),
    (".knob_fmt(", 3, "fx_windows"),
    (".toggle(", 2, "fx_windows"),
    ("faceplate(", 2, "fx_windows"),
    ("faceplate(", 3, "fx_windows"),
    ("dial(", 4, "modulation.rs"),
    ("section(", 3, "synth_ui.rs"),
    ("knob(", 3, "synth_ui.rs"),
    ("knob_i(", 3, "synth_ui.rs"),
    ("led_toggle(", 4, "units.rs"),
    ("amp_section(", 3, "units.rs"),
    ("field(", 4, "center.rs"),
    ("line_name(", 2, "center.rs"),
    ("label(", 1, "phase.rs"),
    ("lever(", 4, "units.rs"),
    ("lever(", 5, "units.rs"),
    ("key(", 2, "fx_windows"),
    ("widgets::button(", 1, ""),
    ("widgets::switch(", 2, ""),
    ("slider(", 8, "fx_windows/width.rs"),
    ("empty_state(", 2, ""),
    ("empty_state(", 3, ""),
    ("apply(", 4, "pianoroll.rs"),
    ("group(", 2, "generate_ui.rs"),
    ("caption_line(", 2, "synth_ui.rs"),
    ("row_label(", 2, "synth_ui.rs"),
];

/// Skips `n` arguments at the start of `s`: up to the `n`th comma outside
/// brackets and string literals.
fn skip_args(s: &str, n: usize) -> Option<&str> {
    if n == 0 {
        return Some(s);
    }
    let (mut depth, mut commas, mut in_str, mut esc) = (0i32, 0, false, false);
    for (i, ch) in s.char_indices() {
        if in_str {
            match ch {
                _ if esc => esc = false,
                '\\' => esc = true,
                '"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
            ',' if depth == 0 => {
                commas += 1;
                if commas == n {
                    return Some(&s[i + 1..]);
                }
            }
            ';' => return None,
            _ => {}
        }
    }
    None
}

/// The keys the source code asks for.
fn source_keys() -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for (f, text) in source_texts() {
        let path = f.to_string_lossy().replace('\\', "/");
        for (pat, skip, files) in CALLS {
            if !path.contains(files) {
                continue;
            }
            let mut from = 0;
            while let Some(i) = text[from..].find(pat) {
                let at = from + i;
                from = at + pat.len();
                let before = text[..at].chars().next_back();
                if !pat.starts_with('.') && before.is_some_and(|c| c.is_alphanumeric() || c == '_')
                {
                    continue;
                }
                let Some(rest) = skip_args(&text[from..], skip) else {
                    continue;
                };
                // rustfmt may put the literal on the next line.
                let Some(rest) = rest.trim_start().strip_prefix('"') else {
                    continue;
                };
                if let Some(k) = literal(rest) {
                    if k.chars().any(char::is_alphabetic) {
                        keys.insert(k);
                    }
                }
            }
        }
    }
    keys
}

/// Keys that are drawn through `tr` from tables elsewhere: commands,
/// play modes, time formats, panel names, Settings' pages, the Effects
/// menu's categories and effects.
fn dynamic_keys() -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for c in crate::keymap::Cmd::ALL {
        keys.insert(c.label().to_string());
        keys.insert(c.group().to_string());
    }
    for k in crate::keymap::KeySet::ALL {
        keys.insert(k.name().to_string());
    }
    for m in crate::transport::PlayMode::ALL {
        keys.insert(m.label().to_string());
    }
    for f in crate::transport::TimeFormat::ALL {
        keys.insert(f.label().to_string());
    }
    for t in crate::ui::Tab::ALL {
        keys.insert(t.title().to_string());
    }
    for p in crate::settings::PAGES {
        keys.insert(p.to_string());
    }
    // AI Stems: its sections, their kinds of model and the lists' headings.
    for k in af2_separation::TABS.iter().chain(&af2_separation::KINDS).chain(&af2_separation::PARTS) {
        keys.insert(k.to_string());
    }
    for c in crate::dropouts::CAUSES {
        keys.insert(c.meaning().to_string());
    }
    for w in crate::workspace::Workspace::ALL {
        keys.insert(w.name().to_string());
        keys.insert(w.about().to_string());
    }
    for (cat, items) in crate::fx_menu::categories() {
        keys.insert(cat.to_string());
        for i in items {
            keys.insert(i.name());
            // The effect's controls and their choices, as its window and
            // the rack show them.
            let id = match &i {
                crate::fx_menu::Item::Builtin(e) => e.id().to_string(),
                crate::fx_menu::Item::Fx(id, _) => id.clone(),
                _ => continue,
            };
            for c in crate::fx::controls(&id) {
                // (Named by its key only: shown as the channels' names.)
                if c.hidden && id == af2_fx::effects::mixer::ID {
                    continue;
                }
                keys.insert(c.name);
                keys.extend(c.choices);
            }
        }
    }
    keys.retain(|k| k.chars().any(char::is_alphabetic));
    keys
}

fn all_keys() -> BTreeSet<String> {
    let mut k = source_keys();
    k.extend(dynamic_keys());
    k
}

fn placeholders(s: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = s;
    while let Some(i) = rest.find('{') {
        let after = &rest[i + 1..];
        match after.find('}') {
            Some(j) if after[..j].parse::<usize>().is_ok() => {
                out.insert(after[..j].to_string());
                rest = &after[j + 1..];
            }
            _ => rest = after,
        }
    }
    out
}

fn template(keys: &BTreeSet<String>) -> String {
    let mut s = String::from(
        "# AudiForm 2 language file template: every English text the interface\n\
         # translates. Generated by `cargo test -p audiform2 write_template -- --ignored`;\n\
         # do not edit by hand. See docs/translating.md.\n\
         @name English\n\n",
    );
    for k in keys {
        s.push_str(&escape(k));
        s.push_str(" =\n");
    }
    s
}

/// `s` as it would be written in Rust source, quotes included.
fn rust_literal(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[test]
fn template_lists_every_code_string() {
    let keys = all_keys();
    assert!(keys.len() > 300, "found only {} keys", keys.len());
    // A language file's halves are trimmed, so such a key could never match.
    let padded: Vec<&String> = keys.iter().filter(|k| k.trim() != k.as_str()).collect();
    assert!(
        padded.is_empty(),
        "texts with spaces at an end (pad them outside tr): {padded:?}"
    );
    let text = std::fs::read_to_string(app_dir().join("lang/en.lang")).unwrap_or_default();
    let have: BTreeSet<String> = text
        .lines()
        .filter(|l| !l.trim_start().starts_with(['#', '@']))
        .filter_map(|l| find_separator(l).map(|i| unescape(l[..i].trim_end()).into_owned()))
        .collect();
    let missing: Vec<&String> = keys.iter().filter(|k| !have.contains(*k)).collect();
    assert!(
        missing.is_empty(),
        "lang/en.lang lacks {} of the code's texts (run `cargo test -p audiform2 write_template -- --ignored`): {missing:?}",
        missing.len()
    );
    let unused: Vec<&String> = have.iter().filter(|k| !keys.contains(*k)).collect();
    if !unused.is_empty() {
        eprintln!(
            "lang/en.lang lists {} texts the code no longer asks for: {unused:?}",
            unused.len()
        );
    }
}

#[test]
#[ignore]
fn write_template() {
    std::fs::write(app_dir().join("lang/en.lang"), template(&all_keys())).unwrap();
}

/// Per language: entries in all, those whose English the interface asks
/// for through `tr` now (translated straight away), those whose English
/// is still in the code but not yet routed through `tr`, and the stale
/// ones whose English is no longer in the code at all. Printed with
/// `cargo test -p audiform2 catalog_report -- --nocapture`.
#[test]
fn catalog_report() {
    let keys = all_keys();
    let code: String = source_texts().into_iter().map(|(_, t)| t).collect();
    let mut report = String::new();
    let mut bad = String::new();
    for lang in BUILT_IN.iter().skip(1) {
        let text = built_in_text(lang).unwrap();
        assert!(
            header(text, "name").is_some(),
            "{lang}.lang has no @name line"
        );
        let entries = parse(text);
        let (mut used, mut unrouted, mut stale) = (0, 0, Vec::new());
        for (k, v) in &entries {
            if placeholders(k) != placeholders(v) {
                bad.push_str(&format!(
                    "\n{lang}.lang: placeholders differ in \"{k}\" = \"{v}\""
                ));
            }
            if keys.contains(k.as_ref()) {
                used += 1;
            } else if code.contains(&rust_literal(k)) {
                unrouted += 1;
            } else {
                stale.push(k.to_string());
            }
        }
        let missing = keys
            .iter()
            .filter(|k| !entries.iter().any(|(e, _)| e == k.as_str()))
            .count();
        report.push_str(&format!(
            "{lang:>6}: {:>4} entries, {used:>4} translate the interface now, {unrouted:>4} match text not yet routed, {:>4} stale; {missing:>4} of the code's {} texts untranslated\n",
            entries.len(),
            stale.len(),
            keys.len(),
        ));
        if *lang == "de" {
            report.push_str(&format!(
                "    stale in de (same keys in every language): {stale:?}\n"
            ));
        }
    }
    eprintln!("\nlanguage catalogs:\n{report}");
    assert!(bad.is_empty(), "{bad}");
}

#[test]
fn files_parse() {
    let e = parse("# c\n@name X\nA = B\nx \\= y = z\\nw\nEmpty =\n\\#tag = t\n");
    let e: Vec<(String, String)> = e
        .into_iter()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert_eq!(
        e,
        vec![
            ("A".into(), "B".into()),
            ("x = y".into(), "z\nw".into()),
            ("#tag".into(), "t".into()),
        ]
    );
    assert_eq!(
        header("@name Español\n", "name").as_deref(),
        Some("Español")
    );
    for s in ["a = b", "#x\ny", "back\\slash", "@at"] {
        assert_eq!(parse(&format!("{} = v", escape(s)))[0].0, s);
    }
}

#[test]
fn fills_placeholders() {
    assert_eq!(fill("{1} then {0}", &[&"a", &2]), "2 then a");
    assert_eq!(fill("{x} {5} {", &[&1]), "{x} {5} {");
    set(Some("en"));
    assert_eq!(tr!("Saved {0}", "a.wav"), "Saved a.wav");
    set(Some("de"));
    let de = tr!("Undo {0}", "Cut");
    assert!(de.contains("Cut") && de != "Undo Cut", "{de}");
    set(Some("en"));
}

#[test]
fn english_hands_back_its_input() {
    set(Some("en"));
    assert!(is_english());
    assert_eq!(current(), "en");
    // The very same text, not a copy or a lookup's result.
    let s = String::from("Save As...");
    assert!(std::ptr::eq(tr(&s), s.as_str()));
    assert!(std::ptr::eq(tr("File"), "File"));
}

#[test]
fn a_missing_entry_falls_back_to_english() {
    set(Some("ja"));
    assert!(!is_english());
    assert_eq!(current(), "ja");
    let s = String::from("No such text in any catalog");
    assert!(std::ptr::eq(tr(&s), s.as_str()));
    assert_ne!(tr("File"), "File");
    // No table at all: English.
    set(Some("xx-none"));
    assert!(is_english());
    assert_eq!(tr("File"), "File");
    set(Some("en"));
}

#[test]
fn picks_the_closest_language() {
    assert_eq!(closest("pt_BR.UTF-8"), "pt-BR");
    assert_eq!(closest("pt-PT"), "pt-BR");
    assert_eq!(closest("zh-Hans-CN"), "zh-CN");
    assert_eq!(closest("de_AT"), "de");
    assert_eq!(closest("nl-NL"), "en");
    assert_eq!(closest("ja"), "ja");
    assert_eq!(cjk_script("zh-CN"), Some("zh"));
    assert_eq!(cjk_script("ko"), Some("ko"));
    assert_eq!(cjk_script("de"), None);
}

#[test]
fn loads_languages() {
    let de = load("de").unwrap();
    assert_eq!(de.name, "Deutsch");
    assert_eq!(de.code, "de");
    assert!(de.table.get("Cancel").is_some_and(|t| *t != "Cancel"));
    assert!(load("xx-none").is_none());
    let names: Vec<String> = languages().into_iter().map(|(_, n)| n).collect();
    for n in ["English", "日本語", "Русский", "简体中文", "한국어"] {
        assert!(names.iter().any(|x| x == n), "{n} missing from {names:?}");
    }
}

/// The texts one headless frame of the whole window drew.
fn frame_texts(app: &mut crate::ui::App, ctx: &egui::Context, t: f64) -> Vec<String> {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 900.0),
        )),
        time: Some(t),
        ..Default::default()
    };
    let out = ctx.run(input, |ctx| app.update_ui(ctx));
    fn walk(s: &egui::Shape, out: &mut Vec<String>) {
        match s {
            egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut texts = Vec::new();
    for c in &out.shapes {
        walk(&c.shape, &mut texts);
    }
    texts
}

#[test]
fn switching_language_changes_the_menu_bar() {
    set(Some("en"));
    let mut st = crate::state::State::new();
    st.prefs.splashes = false;
    let ctx = egui::Context::default();
    st.theme.apply(&ctx);
    st.theme_changed = false;
    let mut app = crate::ui::App::headless(st);
    let mut t = 100.0;
    let mut texts = Vec::new();
    for _ in 0..3 {
        t += 1.0 / 60.0;
        texts = frame_texts(&mut app, &ctx, t);
    }
    for m in ["File", "Edit", "Multitrack", "View", "Help"] {
        assert!(texts.iter().any(|x| x == m), "{m} not drawn: {texts:?}");
    }
    set(Some("de"));
    for _ in 0..2 {
        t += 1.0 / 60.0;
        texts = frame_texts(&mut app, &ctx, t);
    }
    set(Some("en"));
    for m in ["Datei", "Bearbeiten", "Hilfe"] {
        assert!(texts.iter().any(|x| x == m), "{m} not drawn: {texts:?}");
    }
    assert!(!texts.iter().any(|x| x == "File"), "{texts:?}");
}

/// Texts drawn in boxes of a fixed width (not grown with `fit_width`)
/// fit them in every language: (text, font size, box width).
#[test]
fn fixed_width_labels_fit() {
    const SPOTS: [(&str, f32, f32); 7] = [
        ("Output", 9.5, 60.0),     // Band EQ's output column
        ("Frequency", 11.0, 70.0), // Notch filter row heads
        ("Depth", 11.0, 70.0),
        ("Notch", 11.0, 70.0),
        ("AMP", 11.0, 46.0), // the synth's row labels
        ("FILTER", 11.0, 46.0),
        ("Low Cut", 10.0, 90.0), // Vox Strip's switch
    ];
    let ctx = egui::Context::default();
    let mut too_wide = Vec::new();
    for lang in BUILT_IN {
        set(Some(lang));
        crate::skin::install_fonts(&ctx, "");
        let _ = ctx.run(Default::default(), |_| {});
        let _ = ctx.run(Default::default(), |ctx| {
            for (text, size, w) in SPOTS {
                let shown = tr(text).to_string();
                let tw = ctx.fonts(|f| {
                    f.layout_no_wrap(
                        shown.clone(),
                        egui::FontId::proportional(size),
                        egui::Color32::WHITE,
                    )
                    .size()
                    .x
                });
                if tw > w {
                    too_wide.push(format!("{lang}: {shown} ({tw:.0} > {w})"));
                }
            }
        });
    }
    set(Some("en"));
    crate::skin::install_fonts(&ctx, "");
    assert!(too_wide.is_empty(), "{too_wide:?}");
}

/// What a lookup costs, English and German, printed with
/// `cargo test -p audiform2 --release lookup_cost -- --ignored --nocapture`.
/// (A test build keeps the language per thread; the program's own
/// English path is one atomic load.)
#[test]
#[ignore]
fn lookup_cost() {
    let keys = [
        "File",
        "Edit",
        "Save As...",
        "Cancel",
        "Mute (Ctrl+Shift: every track)",
        "No such text in any catalog",
    ];
    for lang in ["en", "de", "ja"] {
        set(Some(lang));
        let n = 2_000_000;
        let t = std::time::Instant::now();
        let mut len = 0;
        for _ in 0..n {
            for k in &keys {
                len += tr(std::hint::black_box(k)).len();
            }
        }
        let ns = t.elapsed().as_nanos() as f64 / (n * keys.len()) as f64;
        eprintln!("{lang}: {ns:.2} ns a lookup ({len})");
    }
    set(Some("en"));
}

/// Whether the context's fonts draw all of `s` (after one pass, as fonts
/// set in a pass take effect at the next).
fn draws(ctx: &egui::Context, s: &str) -> bool {
    let _ = ctx.run(Default::default(), |_| {});
    let mut has = false;
    let _ = ctx.run(Default::default(), |ctx| {
        has = ctx.fonts(|f| f.has_glyphs(&egui::FontId::proportional(14.0), s));
    });
    has
}

#[test]
fn the_language_list_draws_every_name_in_english() {
    // The picker shows each language in its own script, while the
    // interface is still English.
    let ctx = egui::Context::default();
    set(Some("en"));
    crate::skin::install_fonts(&ctx, "");
    crate::skin::show_every_script(&ctx, "");
    for (name, font) in [
        ("\u{d55c}\u{ad6d}\u{c5b4}", "C:/Windows/Fonts/malgun.ttf"),
        ("\u{7b80}\u{4f53}\u{4e2d}\u{6587}", "C:/Windows/Fonts/msyh.ttc"),
    ] {
        if Path::new(font).exists() {
            assert!(draws(&ctx, name), "{name} not drawable in the list");
        }
    }
}

#[test]
fn chinese_and_korean_get_a_system_font_when_chosen() {
    let ctx = egui::Context::default();
    set(Some("en"));
    crate::skin::install_fonts(&ctx, "");
    let english_hangul = draws(&ctx, "파일");
    for (lang, text, font) in [
        ("ko", "파일 편집", "C:/Windows/Fonts/malgun.ttf"),
        ("zh-CN", "文件 编辑", "C:/Windows/Fonts/msyh.ttc"),
    ] {
        set(Some(lang));
        crate::skin::install_fonts(&ctx, "");
        let has = draws(&ctx, text);
        if Path::new(font).exists() {
            assert!(has, "{lang}: {text} not drawable with {font}");
        }
    }
    set(Some("en"));
    crate::skin::install_fonts(&ctx, "");
    eprintln!("English fonts draw Hangul: {english_hangul}");
}
