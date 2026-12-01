# Translating AudiForm 2

AudiForm 2's interface is written in English, and each other language is
one plain-text file in [`app/lang/`](../app/lang/). The files are built
into the program; nothing is downloaded and there's no web engine.

Built in: English, Español, Français, Deutsch, Português (Brasil),
Italiano, 日本語, 한국어, 简体中文 and Русский. To pick one, go to
**Edit > Settings... > Appearance > Language**. The change applies
immediately. The default, *System default*, follows the operating
system's display language and falls back to English. To try a language
for one run without changing the setting, start AudiForm 2 with the
environment variable `AF2_LANG` set to its code (for example
`AF2_LANG=ja`).

## The file format

```
# Comments start with #.
@name Deutsch

Cancel = Abbrechen
Save As... = Speichern unter...
Saved {0} = {0} gespeichert
```

- The `@name` line holds the language's name in that language, as the
  Language menu shows it.
- Each entry is `English = Translation`, one per line. The English text
  is the key and must match the program's text exactly, including
  capitals, `...` and punctuation.
- `{0}`, `{1}`, ... are filled in by the program with a file name, a
  number and so on. Keep every one, but move them wherever the
  sentence needs them.
- In either half, write `\n` for a line break, `\=` for an equals sign
  and `\\` for a backslash.
- A missing entry, or one with nothing after the `=`, shows the English.
- Shortcut keys (`Ctrl+S`), units (dB, Hz, ms), theme names and the
  brand name aren't translated.

Use the terms people already know from the leading audio editors in
that language, such as Adobe Audition's localized menus: for example
*Normalisieren*, *Fondu en entrée* and *ノーマライズ*.

## About the built-in translations

The built-in translations were machine-assisted: written with an AI
model, following the terms of Adobe Audition's localized versions where
they exist, and checked only for completeness and placeholders, not by
native speakers. Corrections are very welcome, whether a better word, a
wrong meaning or a text too long for its button: open an issue or a pull
request with the changed lines, or try the fix first with a file in the
settings folder's `lang` folder as described below.

## Fixing a translation without rebuilding

Put a file of the same name in the settings folder's `lang` folder:

- Windows: `%APPDATA%\Audiform2\lang\de.lang`
- macOS: `~/Library/Application Support/Audiform2/lang/de.lang`
- Linux: `~/.local/share/Audiform2/lang/de.lang` (or under `$XDG_DATA_HOME`)

It needs only the entries you want to change. They're read over the
built-in ones the first time that language is shown after AudiForm 2
starts, so restart after editing.

## Fonts

Nothing is bundled. Japanese, Chinese and Korean use a font that comes
with the system, read only when one of those languages is picked (and,
for Japanese, the font the themes already use for their Japanese
titles): Microsoft YaHei or SimSun for Chinese and Malgun Gothic or
Gulim for Korean on Windows, PingFang and Apple SD Gothic Neo on macOS,
Noto Sans CJK on Linux. With none of them installed those characters
show as boxes.

## Adding a language

1. Copy [`app/lang/en.lang`](../app/lang/en.lang), the template that
   lists every English text the interface translates, to
   `app/lang/<code>.lang`. Use a BCP 47 code such as `nl`, `pl`, `zh-TW`
   or `pt-PT`.
2. Set `@name` and fill in the right-hand sides.
3. To try it out, put the file in the settings folder's `lang` folder as
   above. It shows up in the Language list after a restart, with no
   rebuild.
4. To build it in, add it to `BUILT_IN` in
   [`app/src/i18n.rs`](../app/src/i18n.rs). If its script needs a font
   egui lacks (Thai, Arabic, Hebrew, Devanagari, ...), add system font
   paths for it in `language_cjk_font` in
   [`app/src/skin.rs`](../app/src/skin.rs) and its code to `cjk_script`.
   To have it chosen automatically, add its Windows LANGID to
   `os_language` and its code to `closest`.

## For developers

- Show text with `tr("English")`. When it has values in it, use
  `tr!("Saved {0} to {1}", name, path)`. For text kept in tables and
  translated where it's drawn, mark the literal with `mark("English")`
  and draw it with `tr(text)`. The key must be a string literal so the
  test can find it. In Settings, `group` and `note` translate their
  title and text themselves, as do a few other helpers (the effect
  windows' dials, plates and keys, `widgets::button`, `widgets::switch`,
  undo step names given to `commit_session`); the test's `CALLS` table
  lists them with the argument that holds the text.
- With English shown, `tr` costs one atomic load and hands back the
  text it was given. Another language is one lookup in a table built
  once, with no allocation.
- Command names, play modes, time formats, panel names, Settings' pages
  and the Effects menu's categories and effects are collected from
  their tables, so wrap them in `tr()` where they're shown.
- Never translate a string that's saved, compared or used as an id.
  Translate it only where it's drawn. egui makes a window's id from its
  title, so a window that must keep its place across a language change
  needs `.id(...)`.
- A label in a box sized for English can use `i18n::fit_width` to grow
  when a translation is longer.
- After adding or changing English text, run

  ```
  cargo test -p audiform2 write_template -- --ignored
  cargo test -p audiform2 catalog_report -- --nocapture
  ```

  The first command regenerates `en.lang` (the test
  `template_lists_every_code_string` fails until it's current). The
  second prints, for each language, how many entries translate the
  interface now, how many match text not yet routed through `tr`, the
  stale ones whose English is no longer in the code, and how many of the
  code's texts have no entry yet. It fails only when an entry's `{0}`
  placeholders don't match its English.
