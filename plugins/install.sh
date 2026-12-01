#!/bin/sh
# Builds the native plug-ins in this folder and copies them into AudiForm 2's
# plug-ins folder. Then press Reload Native Plug-ins in the Audio Plug-In
# Manager (or wait: AudiForm 2 reloads changed plug-ins while nothing plays).
#
#   ./install.sh             all of them
#   ./install.sh af2-drive   one package
set -e
cd "$(dirname "$0")"
export CARGO_TARGET_DIR="$PWD/target"
if [ -n "$1" ]; then cargo build --release -p "$1"; else cargo build --release; fi

case "$(uname -s)" in
    Darwin) dest="$HOME/Library/Application Support/Audiform2/plugins"; ext=dylib ;;
    MINGW*|MSYS*|CYGWIN*) dest="$APPDATA/Audiform2/plugins"; ext=dll ;;
    *) dest="${XDG_DATA_HOME:-$HOME/.local/share}/Audiform2/plugins"; ext=so ;;
esac
mkdir -p "$dest"
want=$(echo "$1" | tr - _)
for f in target/release/*."$ext"; do
    [ -e "$f" ] || continue
    base=$(basename "$f" ."$ext"); base=${base#lib}
    if [ -z "$want" ] || [ "$base" = "$want" ]; then
        cp "$f" "$dest/"
        echo "Copied $(basename "$f") to $dest"
    fi
done
