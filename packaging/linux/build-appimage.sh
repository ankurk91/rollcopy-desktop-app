#!/usr/bin/env bash
# Builds dist/Rollcopy-<version>-x86_64.AppImage from the release binary,
# using a pinned, checksummed linuxdeploy. Runs in CI and locally.
#
# The AppImage still needs these on the host (they can't be bundled):
#   usbmuxd (system daemon, talks to the phone) and ffmpeg (video conversion).
set -euo pipefail

ID=io.github.ankurk91.rollcopy-desktop-app
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)}"
APPDIR="$ROOT/target/AppDir"
OUT="$ROOT/dist"
BIN="$ROOT/target/release/rollcopy"

if [[ ! -x "$BIN" ]]; then
    cargo build --release -p rollcopy-app --manifest-path "$ROOT/Cargo.toml"
fi

mkdir -p "$OUT"
# shellcheck source=linuxdeploy.sh
source "$ROOT/packaging/linux/linuxdeploy.sh"

rm -rf "${APPDIR:?}"
mkdir -p "$APPDIR/usr/share/metainfo" "$APPDIR/usr/share/doc/rollcopy"
# Written by packaging/notices.sh (release.yml runs it first).
if [[ -f "$ROOT/target/release/THIRD-PARTY-NOTICES.txt" ]]; then
    cp "$ROOT/target/release/THIRD-PARTY-NOTICES.txt" "$APPDIR/usr/share/doc/rollcopy/"
else
    echo "warning: no target/release/THIRD-PARTY-NOTICES.txt; run packaging/notices.sh" >&2
fi
# appimagetool looks for the older .appdata.xml name.
cp "$ROOT/packaging/linux/$ID.metainfo.xml" "$APPDIR/usr/share/metainfo/$ID.appdata.xml"
export LINUXDEPLOY_OUTPUT_VERSION="$VERSION"
cd "$OUT"
"$LD" --appdir "$APPDIR" \
    --executable "$BIN" \
    --desktop-file "$ROOT/packaging/linux/$ID.desktop" \
    --icon-file "$ROOT/packaging/icons/$ID.svg" \
    --output appimage
ls -l "$OUT"/*.AppImage
