// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Builds the icon (`assets/icon/audiform2.ico`) and version text into
//! audiform2.exe on Windows. `embed-resource` finds the Windows SDK's
//! rc.exe through the registry, so it need not be on PATH.

/// The built-in translations, packed (deflate) into OUT_DIR: unpacked,
/// each repeats every English text, so all nine came to 1.5 MB of the
/// program. Only the one chosen is unpacked (src/i18n.rs).
const LANGS: [&str; 9] = ["es", "fr", "de", "pt-BR", "it", "ja", "ko", "zh-CN", "ru"];

fn pack_languages() {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    for code in LANGS {
        let src = format!("lang/{code}.lang");
        println!("cargo:rerun-if-changed={src}");
        let text = std::fs::read(&src).unwrap_or_else(|e| panic!("{src}: {e}"));
        let packed = miniz_oxide::deflate::compress_to_vec(&text, 10);
        std::fs::write(out.join(format!("{code}.lang.z")), packed).unwrap();
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../assets/icon/audiform2.ico");
    pack_languages();
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows_resource();
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            function_map();
        }
    }
}

/// `audiform2.map` beside the program: which function sits where, to read
/// a crash report's addresses with (scripts/crash_lookup.py). It changes
/// nothing in the program. Keep the one of every build given out.
#[cfg(windows)]
fn function_map() {
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    // <target>/<profile>/build/audiform2-<hash>/out
    if let Some(dir) = out.ancestors().nth(3) {
        println!("cargo:rustc-link-arg-bins=/MAP:{}", dir.join("audiform2.map").display());
    }
}

#[cfg(windows)]
fn windows_resource() {
    use std::path::PathBuf;
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico = dir.join("../assets/icon/audiform2.ico");
    let ico = ico.canonicalize().unwrap_or(ico);
    // rc.exe takes forward slashes; drop the verbatim prefix canonicalize adds.
    let ico = ico.to_string_lossy().replace('\\', "/");
    let ico = ico.trim_start_matches("//?/");
    let v = |k: &str| std::env::var(k).unwrap_or_else(|_| "0".into());
    let (a, b, c) = (
        v("CARGO_PKG_VERSION_MAJOR"),
        v("CARGO_PKG_VERSION_MINOR"),
        v("CARGO_PKG_VERSION_PATCH"),
    );
    let rc = format!(
        r#"1 ICON "{ico}"
1 VERSIONINFO
FILEVERSION {a},{b},{c},0
PRODUCTVERSION {a},{b},{c},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "AudiForm 2"
      VALUE "ProductName", "AudiForm 2"
      VALUE "InternalName", "audiform2"
      VALUE "OriginalFilename", "audiform2.exe"
      VALUE "FileVersion", "{a}.{b}.{c}"
      VALUE "ProductVersion", "{a}.{b}.{c}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("audiform2.rc");
    std::fs::write(&out, rc).expect("write audiform2.rc");
    if let Err(e) = embed_resource::compile(&out, embed_resource::NONE).manifest_optional() {
        // A build without the icon still works; say why it has none.
        println!("cargo:warning=no exe icon: {e}");
    }
}
