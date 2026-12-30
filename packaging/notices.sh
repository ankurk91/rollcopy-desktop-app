#!/usr/bin/env bash
# Writes target/release/THIRD-PARTY-NOTICES.txt: the licences of the crates built
# into rollcopy for TARGET (default: this machine's). The .deb, AppImage,
# tarball, zip and installer ship it. Needs cargo-about 0.9.3:
#   cargo install cargo-about --version 0.9.3 --locked --features cli
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$ROOT/target/release"
TARGET="${1:-$(rustc -vV | sed -n 's/^host: //p')}"
cargo about generate \
    --locked \
    -c "$ROOT/packaging/about.toml" \
    -m "$ROOT/crates/rollcopy-app/Cargo.toml" \
    --target "$TARGET" \
    -o "$ROOT/target/release/THIRD-PARTY-NOTICES.txt" \
    "$ROOT/packaging/about.hbs"
echo "wrote target/release/THIRD-PARTY-NOTICES.txt for $TARGET"
