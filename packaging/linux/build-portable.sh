#!/usr/bin/env bash
# Builds dist/rollcopy-<version>-x86_64.tar.gz: Rollcopy with ffmpeg and
# ffprobe and the libraries they need, in one folder that runs from
# anywhere. FlatPark's Flatpak unpacks it inside the org.freedesktop.Platform
# runtime; it also works as a plain download. Runs in CI and locally; needs
# Ubuntu's ffmpeg installed.
#
# linuxdeploy copies each binary's libraries into usr/lib and points the
# binaries there ($ORIGIN-relative RPATH), leaving out the base system ones
# (glibc, GL, X11, …) that every desktop and the Flatpak runtime have.
# usbmuxd stays on the host: it's a system service.
#
# Layout: rollcopy/usr/bin/{rollcopy,ffmpeg,ffprobe}, rollcopy/usr/lib/…
# Rollcopy runs the ffmpeg next to its own binary when there is one.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
VERSION="${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)}"
DIR="$ROOT/target/portable"
OUT="$ROOT/dist"
BIN="$ROOT/target/release/rollcopy"

if [[ ! -x "$BIN" ]]; then
    cargo build --release -p rollcopy-app --manifest-path "$ROOT/Cargo.toml"
fi
for tool in ffmpeg ffprobe; do
    command -v "$tool" >/dev/null || { echo "$tool is not installed" >&2; exit 1; }
done

mkdir -p "$OUT"
# shellcheck source=linuxdeploy.sh
source "$ROOT/packaging/linux/linuxdeploy.sh"

rm -rf "${DIR:?}"
mkdir -p "$DIR/rollcopy"
"$LD" --appdir "$DIR/rollcopy" \
    --executable "$BIN" \
    --executable "$(command -v ffmpeg)" \
    --executable "$(command -v ffprobe)"
# linuxdeploy's AppImage extras aren't needed in a plain folder.
rm -f "$DIR/rollcopy/AppRun" "$DIR/rollcopy/"*.desktop "$DIR/rollcopy/.DirIcon"
cp "$ROOT/LICENSE" "$DIR/rollcopy/"
# Written by packaging/notices.sh (release.yml runs it first).
if [[ -f "$ROOT/target/release/THIRD-PARTY-NOTICES.txt" ]]; then
    cp "$ROOT/target/release/THIRD-PARTY-NOTICES.txt" "$DIR/rollcopy/"
else
    echo "warning: no target/release/THIRD-PARTY-NOTICES.txt; run packaging/notices.sh" >&2
fi

TARBALL="$OUT/rollcopy-$VERSION-x86_64.tar.gz"
# Fixed owner, order and times, so the same inputs give the same bytes.
tar --sort=name --owner=0 --group=0 --numeric-owner \
    --mtime="@${SOURCE_DATE_EPOCH:-0}" \
    -C "$DIR" -cf - rollcopy | gzip -n -9 > "$TARBALL"
ls -l "$TARBALL"
