#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds the Windows plug-in host (af2-plughost.exe) on Linux and puts it
# beside the Linux program in target/release, where AudiForm 2 looks for
# it, so Windows plug-ins run through Wine (see docs/wine.md).
#
#   scripts/build-wine-host.sh            the host
#   scripts/build-wine-host.sh --tests    also the Windows test plug-ins, in
#                                         target/wine-test, then the Wine test
#
# Needs clang and lld (cargo-xwin, installed if missing, fetches the MSVC
# libraries the first time and accepts their licence for you).
set -euo pipefail
cd "$(dirname "$0")/.."

TARGET=x86_64-pc-windows-msvc
rustup target add "$TARGET" >/dev/null
command -v cargo-xwin >/dev/null || cargo install cargo-xwin --locked

cargo xwin build --release --target "$TARGET" -p af2-vst3 --bin af2-plughost
mkdir -p target/release
cp "target/$TARGET/release/af2-plughost.exe" target/release/
echo "target/release/af2-plughost.exe is ready (keep it beside audiform2)."

if [[ "${1:-}" == "--tests" ]]; then
    cargo xwin build --release --target "$TARGET" -p af2-vst3-testplug -p af2-clap-testplug
    mkdir -p target/wine-test
    cp "target/$TARGET/release/"{af2-plughost.exe,af2_vst3_testplug.dll,af2_clap_testplug.dll} target/wine-test/
    AF2_WINE_TEST_DIR="$PWD/target/wine-test" cargo test -p af2-vst3 --test wine -- --nocapture
fi
