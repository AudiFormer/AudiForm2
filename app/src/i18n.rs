// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! The interface's languages.
//!
//! English is the source language and the English text is the key: code
//! writes `tr("Save As...")` (or `tr!("Saved {0}", name)` when there is
//! something to fill in) and gets the current language's text back, or
//! the English when that language has no entry for it. Strings kept in
//! tables and translated where they are drawn are marked with [`mark`]
//! so the completeness test finds them.
//!
//! Cost: with English shown, [`tr`] is one atomic load and a branch; it
//! hands back the text it was given. Another language is one lookup in a
//! table built once when the language is first shown, keyed and valued
//! by `&'static str` (built-in files are borrowed, never copied), with a
//! small fast hash. Nothing is allocated per call.
//!
//! Each language is a plain-text file in `app/lang/` (`es.lang`,
//! `ja.lang`, ...), built into the program. A file of the same name in
//! `<data folder>/lang/` is read over it when the language is first
//! shown, so a translation can be corrected without rebuilding, and a new
//! file there adds a language. See `docs/translating.md`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::AtomicPtr;
use std::sync::{Mutex, OnceLock};

/// Fills a translated text's `{0}`, `{1}`, ... with the values given.
/// The key must be a literal so the completeness test can see it.
macro_rules! tr {
    ($key:literal $(,)?) => {
        $crate::i18n::tr($key)
    };
    ($key:literal, $($arg:expr),+ $(,)?) => {
        $crate::i18n::fill(
            $crate::i18n::tr($key),
            &[$(&$arg as &dyn ::std::fmt::Display),+],
        )
    };
}

/// The languages built into the program: (code, file packed by build.rs;
/// empty for English).
const PACKED: [(&str, &[u8]); 10] = [
    ("en", &[]),
    ("es", include_bytes!(concat!(env!("OUT_DIR"), "/es.lang.z"))),
    ("fr", include_bytes!(concat!(env!("OUT_DIR"), "/fr.lang.z"))),
    ("de", include_bytes!(concat!(env!("OUT_DIR"), "/de.lang.z"))),
    ("pt-BR", include_bytes!(concat!(env!("OUT_DIR"), "/pt-BR.lang.z"))),
    ("it", include_bytes!(concat!(env!("OUT_DIR"), "/it.lang.z"))),
    ("ja", include_bytes!(concat!(env!("OUT_DIR"), "/ja.lang.z"))),
    ("ko", include_bytes!(concat!(env!("OUT_DIR"), "/ko.lang.z"))),
    ("zh-CN", include_bytes!(concat!(env!("OUT_DIR"), "/zh-CN.lang.z"))),
    ("ru", include_bytes!(concat!(env!("OUT_DIR"), "/ru.lang.z"))),
];

/// The codes of the languages built into the program, English first.
pub const BUILT_IN: [&str; 10] = {
    let mut out = [""; 10];
    let mut i = 0;
    while i < 10 {
        out[i] = PACKED[i].0;
        i += 1;
    }
    out
};

/// A built-in language's file, unpacked the first time it is asked for
/// ("" for English; None for a language not built in).
pub fn built_in_text(code: &str) -> Option<&'static str> {
    static TEXTS: [OnceLock<&'static str>; 10] = [const { OnceLock::new() }; 10];
    let i = PACKED.iter().position(|(c, _)| *c == code)?;
    Some(TEXTS[i].get_or_init(|| {
        let packed = PACKED[i].1;
        if packed.is_empty() {
            return "";
        }
        let bytes = miniz_oxide::inflate::decompress_to_vec(packed).unwrap_or_default();
        Box::leak(String::from_utf8_lossy(&bytes).into_owned().into_boxed_str())
    }))
}

/// FxHash (as in rustc): a multiply and a rotate per eight bytes, far
/// cheaper than the default SipHash for short UI strings. The keys are
/// the program's own text, so hash flooding is not a concern.
#[derive(Default, Clone, Copy)]
pub struct FxHasher(u64);

impl Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            let w = u64::from_le_bytes(c.try_into().unwrap());
            self.0 = (self.0.rotate_left(5) ^ w).wrapping_mul(K);
        }
        let rest = chunks.remainder();
        if !rest.is_empty() {
            let mut buf = [0u8; 8];
            buf[..rest.len()].copy_from_slice(rest);
            self.0 = (self.0.rotate_left(5) ^ u64::from_le_bytes(buf)).wrapping_mul(K);
        }
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

type Table = HashMap<&'static str, &'static str, BuildHasherDefault<FxHasher>>;

/// One language's table.
pub struct Lang {
    pub code: String,
    /// The language's name in itself ("Español", "日本語").
    pub name: String,
    table: Table,
}

/// The language now shown; null is English.
#[cfg_attr(test, allow(dead_code))]
static CURRENT: AtomicPtr<Lang> = AtomicPtr::new(std::ptr::null_mut());

// Tests run in parallel threads and many read English text: in a test
// build the shown language is per thread, so a test that switches
// language changes nothing for the others.
#[cfg(test)]
thread_local! {
    static TEST_CURRENT: std::cell::Cell<*mut Lang> = const { std::cell::Cell::new(std::ptr::null_mut()) };
}

#[inline(always)]
fn current_ptr() -> *mut Lang {
    #[cfg(not(test))]
    {
        CURRENT.load(std::sync::atomic::Ordering::Acquire)
    }
    #[cfg(test)]
    {
        TEST_CURRENT.with(|c| c.get())
    }
}

fn store(p: *mut Lang) {
    #[cfg(not(test))]
    CURRENT.store(p, std::sync::atomic::Ordering::Release);
    #[cfg(test)]
    TEST_CURRENT.with(|c| c.set(p));
}

/// Languages read so far, by code. Each is read once and kept for the
/// life of the program, so `tr` can hand out `&'static` text.
fn loaded() -> &'static Mutex<HashMap<String, &'static Lang>> {
    static L: OnceLock<Mutex<HashMap<String, &'static Lang>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The text for `english` in the current language.
#[inline]
pub fn tr(english: &str) -> &str {
    let p = current_ptr();
    if p.is_null() {
        return english;
    }
    lookup(p, english)
}

#[inline(never)]
fn lookup(p: *mut Lang, english: &str) -> &str {
    // SAFETY: CURRENT only ever holds null or a leaked `&'static Lang`.
    let lang: &'static Lang = unsafe { &*p };
    lang.table.get(english).copied().unwrap_or(english)
}

/// True while English is shown (no table: `tr` hands back its input).
#[inline]
pub fn is_english() -> bool {
    current_ptr().is_null()
}

/// The width for a label in a box laid out `min` wide for English: `min`,
/// or the text's own width when a translation is longer. English is not
/// measured (its labels were sized to fit).
pub fn fit_width(ui: &egui::Ui, text: &str, min: f32) -> f32 {
    if is_english() {
        return min;
    }
    let font = egui::TextStyle::Body.resolve(ui.style());
    let w = ui.fonts(|f| {
        f.layout_no_wrap(text.to_string(), font, egui::Color32::WHITE)
            .size()
            .x
    });
    min.max(w.ceil() + 2.0)
}

/// Marks a string to be translated where it is drawn (with [`tr`]).
pub const fn mark(english: &str) -> &str {
    english
}

/// Puts `args` in place of `{0}`, `{1}`, ... in `text`.
pub fn fill(text: &str, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let n = after.find('}').and_then(|j| {
            after[..j]
                .parse::<usize>()
                .ok()
                .filter(|&n| n < args.len())
                .map(|n| (n, j))
        });
        match n {
            Some((n, j)) => {
                use std::fmt::Write;
                let _ = write!(out, "{}", args[n]);
                rest = &after[j + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The code of the language now shown ("en" for English).
pub fn current() -> &'static str {
    let p = current_ptr();
    if p.is_null() {
        "en"
    } else {
        // SAFETY: as in `tr`.
        let lang: &'static Lang = unsafe { &*p };
        lang.code.as_str()
    }
}

/// Shows the interface in `code` (None or "": the system's language).
/// Codes with no table fall back to English.
pub fn set(code: Option<&str>) {
    let code = match code {
        Some(c) if !c.trim().is_empty() => c.trim().to_string(),
        _ => system_language(),
    };
    let lang = if code == "en" { None } else { load(&code) };
    let p = lang.map_or(std::ptr::null_mut(), |l| l as *const Lang as *mut Lang);
    store(p);
}

/// Every language there is: (code, name in itself), built-in ones
/// first, then any others found in `<data folder>/lang/`.
pub fn languages() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = BUILT_IN
        .iter()
        .map(|code| {
            let text = built_in_text(code).unwrap_or("");
            let name = if text.is_empty() {
                "English".to_string()
            } else {
                header(text, "name").unwrap_or_else(|| code.to_string())
            };
            (code.to_string(), name)
        })
        .collect();
    if let Ok(dir) = std::fs::read_dir(user_dir()) {
        let mut extra: Vec<(String, String)> = dir
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                if path.extension()? != "lang" {
                    return None;
                }
                let code = path.file_stem()?.to_str()?.to_string();
                if BUILT_IN.contains(&code.as_str()) {
                    return None;
                }
                let text = std::fs::read_to_string(&path).ok()?;
                let name = header(&text, "name").unwrap_or_else(|| code.clone());
                Some((code, name))
            })
            .collect();
        extra.sort();
        out.extend(extra);
    }
    out
}

/// Where users put their own language files.
pub fn user_dir() -> std::path::PathBuf {
    crate::state::data_dir().join("lang")
}

fn leak(s: Cow<'_, str>) -> &'static str {
    Box::leak(s.into_owned().into_boxed_str())
}

/// Reads language `code`: the built-in file, then the user's file of the
/// same name over it. None when neither exists.
fn load(code: &str) -> Option<&'static Lang> {
    let mut map = loaded().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(l) = map.get(code) {
        return Some(l);
    }
    let built_in: Option<&'static str> = built_in_text(code).filter(|t| !t.is_empty());
    let user = std::fs::read_to_string(user_dir().join(format!("{code}.lang"))).ok();
    if built_in.is_none() && user.is_none() {
        return None;
    }
    let mut lang = Lang {
        code: code.to_string(),
        name: code.to_string(),
        table: Table::default(),
    };
    if let Some(text) = built_in {
        if let Some(n) = header(text, "name") {
            lang.name = n;
        }
        let entries = parse(text);
        lang.table.reserve(entries.len());
        for (k, v) in entries {
            // Borrowed from the built-in file unless it had escapes.
            let k: &'static str = match k {
                Cow::Borrowed(s) => s,
                o => leak(o),
            };
            let v: &'static str = match v {
                Cow::Borrowed(s) => s,
                o => leak(o),
            };
            lang.table.insert(k, v);
        }
    }
    if let Some(text) = user.as_deref() {
        if let Some(n) = header(text, "name") {
            lang.name = n;
        }
        for (k, v) in parse(text) {
            let k = match lang.table.get_key_value(k.as_ref()) {
                Some((k, _)) => *k,
                None => leak(k),
            };
            lang.table.insert(k, leak(v));
        }
    }
    let lang: &'static Lang = Box::leak(Box::new(lang));
    map.insert(code.to_string(), lang);
    Some(lang)
}

/// A header line's value: `@name Español`.
fn header(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let rest = l.trim().strip_prefix('@')?.strip_prefix(key)?;
        rest.starts_with(char::is_whitespace)
            .then(|| rest.trim().to_string())
    })
}

/// A language file's entries: `English = Translation`, one per line.
/// Lines starting with `#` are comments and `@` lines are headers. In
/// both halves `\n` is a line break, `\=` an equals sign kept from
/// splitting the line, and `\\` a backslash. An entry with nothing after
/// the `=` is left out (falls back to English).
pub fn parse(text: &str) -> Vec<(Cow<'_, str>, Cow<'_, str>)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('@') {
            continue;
        }
        let Some(split) = find_separator(line) else {
            continue;
        };
        let key = unescape(line[..split].trim_end());
        let value = unescape(line[split + 1..].trim_start());
        if !key.is_empty() && !value.is_empty() {
            out.push((key, value));
        }
    }
    out
}

/// The first `=` not escaped with a backslash.
fn find_separator(line: &str) -> Option<usize> {
    let mut escaped = false;
    for (i, ch) in line.char_indices() {
        match ch {
            '\\' if !escaped => escaped = true,
            '=' if !escaped => return Some(i),
            _ => escaped = false,
        }
    }
    None
}

fn unescape(s: &str) -> Cow<'_, str> {
    if !s.contains('\\') {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(ch) = it.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    Cow::Owned(out)
}

/// Writes `s` as one half of a language file line (for the template).
#[cfg(test)]
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '=' => out.push_str("\\="),
            '#' if out.is_empty() => out.push_str("\\#"),
            '@' if out.is_empty() => out.push_str("\\@"),
            c => out.push(c),
        }
    }
    out
}

/// The CJK script a language needs a system font for, if any: "ja",
/// "zh" or "ko". The fonts are read only when such a language is shown.
pub fn cjk_script(code: &str) -> Option<&'static str> {
    match code.split('-').next().unwrap_or("") {
        "ja" => Some("ja"),
        "zh" => Some("zh"),
        "ko" => Some("ko"),
        _ => None,
    }
}

// ------------------------------------------------------------ the system's language

/// The built-in language closest to the system's, or "en".
pub fn system_language() -> String {
    os_language()
        .map(|tag| closest(&tag))
        .unwrap_or_else(|| "en".into())
}

/// Picks a built-in language for a BCP 47 / POSIX tag ("pt_BR.UTF-8",
/// "zh-Hans-CN", "de-AT").
pub fn closest(tag: &str) -> String {
    let tag = tag.split(['.', '@']).next().unwrap_or("").replace('_', "-");
    let lower = tag.to_ascii_lowercase();
    let primary = lower.split('-').next().unwrap_or("");
    let code = match primary {
        "pt" => "pt-BR",
        "zh" => "zh-CN",
        p => p,
    };
    if BUILT_IN.contains(&code) {
        code.to_string()
    } else {
        "en".to_string()
    }
}

#[cfg(windows)]
fn os_language() -> Option<String> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    // SAFETY: takes nothing, returns the display language's LANGID.
    let id = unsafe { GetUserDefaultUILanguage() };
    let code = match id & 0x3ff {
        0x09 => "en",
        0x0a => "es",
        0x0c => "fr",
        0x07 => "de",
        0x16 => "pt",
        0x10 => "it",
        0x11 => "ja",
        0x12 => "ko",
        0x04 => "zh",
        0x19 => "ru",
        _ => return None,
    };
    Some(code.into())
}

#[cfg(not(windows))]
fn os_language() -> Option<String> {
    for var in ["LC_ALL", "LC_MESSAGES", "LANGUAGE", "LANG"] {
        if let Ok(v) = std::env::var(var) {
            let first = v.split(':').next().unwrap_or("").to_string();
            if !first.is_empty() && first != "C" && first != "POSIX" {
                return Some(first);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        // Apps opened from the Finder get no LANG; ask the system.
        let out = std::process::Command::new("defaults")
            .args(["read", "-g", "AppleLanguages"])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let tag = text
            .split(|c: char| c == '"' || c.is_whitespace() || c == ',' || c == '(')
            .find(|s| s.len() >= 2 && s.chars().next().is_some_and(|c| c.is_ascii_alphabetic()))?;
        return Some(tag.to_string());
    }
    #[allow(unreachable_code)]
    None
}

#[cfg(test)]
mod tests;
