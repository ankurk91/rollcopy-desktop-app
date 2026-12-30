# Sourced by build-appimage.sh and build-portable.sh: downloads the pinned,
# checksummed linuxdeploy once and sets $LD to it. Needs $ROOT.

LINUXDEPLOY_TAG=1-alpha-20251107-1
LINUXDEPLOY_SHA256=c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d

TOOLS="$ROOT/target/appimage-tools"
mkdir -p "$TOOLS"
LD="$TOOLS/linuxdeploy-$LINUXDEPLOY_TAG.AppImage"
if [[ ! -x "$LD" ]]; then
    curl -fsSL -o "$LD.tmp" \
        "https://github.com/linuxdeploy/linuxdeploy/releases/download/$LINUXDEPLOY_TAG/linuxdeploy-x86_64.AppImage"
    echo "$LINUXDEPLOY_SHA256  $LD.tmp" | sha256sum -c --quiet -
    chmod +x "$LD.tmp"
    mv "$LD.tmp" "$LD"
fi
# No FUSE needed (CI runners don't have it).
export APPIMAGE_EXTRACT_AND_RUN=1
