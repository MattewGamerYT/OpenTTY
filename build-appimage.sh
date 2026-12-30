#!/usr/bin/env bash
# Builds OpenTTY-<version>-x86_64.AppImage from the current source tree.
# Usage: ./build-appimage.sh
set -euo pipefail
cd "$(dirname "$0")"

VERSION="$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)"
OUT="OpenTTY-${VERSION}-x86_64.AppImage"
APPDIR="$(pwd)/target/AppDir"

echo "==> cargo build --release"
cargo build --release

echo "==> assembling AppDir"
if [ -d "$APPDIR" ]; then
  find "$APPDIR" -mindepth 1 -delete
fi
mkdir -p "$APPDIR/usr/bin" \
         "$APPDIR/usr/share/applications" \
         "$APPDIR/usr/share/fonts/opentty" \
         "$APPDIR/usr/share/icons/hicolor/128x128/apps" \
         "$APPDIR/usr/share/icons/hicolor/256x256/apps"

install -m755 target/release/opentty                 "$APPDIR/usr/bin/opentty"
install -m644 assets/fonts-slim/*.ttf assets/fonts-slim/*.txt "$APPDIR/usr/share/fonts/opentty/"
install -m644 packaging/opentty.desktop              "$APPDIR/usr/share/applications/opentty.desktop"
install -m644 packaging/opentty.desktop              "$APPDIR/opentty.desktop"
install -m644 packaging/opentty.png                  "$APPDIR/usr/share/icons/hicolor/128x128/apps/opentty.png"
install -m644 packaging/opentty-256.png              "$APPDIR/usr/share/icons/hicolor/256x256/apps/opentty.png"
install -m644 packaging/opentty.png                  "$APPDIR/opentty.png"
ln -sf opentty.png "$APPDIR/.DirIcon"
install -m755 packaging/AppRun                       "$APPDIR/AppRun"

TOOL="target/appimagetool-x86_64.AppImage"
if [ ! -x "$TOOL" ]; then
  echo "==> fetching appimagetool"
  mkdir -p target
  curl -fsSL -o "$TOOL" \
    https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
  chmod +x "$TOOL"
fi

echo "==> packing $OUT"
rm -f "$OUT"
# --appimage-extract-and-run works even where FUSE is unavailable (containers, CI).
ARCH=x86_64 "$TOOL" --appimage-extract-and-run --no-appstream "$APPDIR" "$OUT"
chmod +x "$OUT"
echo "Done: $(pwd)/$OUT"
