#!/usr/bin/env bash
# Builds Veilrig.app and a .dmg around it.
#
#   build-app.sh <version> <path to the (universal) veilrig-ui binary> <output dir>
#
# Signing: with SIGN_IDENTITY set (a "Developer ID Application: ..." identity already in the
# keychain) the app is signed with the hardened runtime, ready for notarization. Without it the
# app gets an ad-hoc signature, which is enough to run on Apple Silicon but means macOS asks for
# the Screen Recording and Accessibility permissions again after every update.
set -euo pipefail

VERSION=${1:?version}
BIN=${2:?path to veilrig-ui}
OUT=${3:?output dir}
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)

APP="$OUT/Veilrig.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/veilrig-ui"
chmod +x "$APP/Contents/MacOS/veilrig-ui"
sed "s/@VERSION@/$VERSION/g" "$HERE/Info.plist.in" > "$APP/Contents/Info.plist"

# AppIcon.icns from the one 1024 px PNG.
ICONSET="$(mktemp -d)/AppIcon.iconset"
mkdir -p "$ICONSET"
for s in 16 32 128 256 512; do
  sips -z "$s" "$s" "$ROOT/packaging/icon.png" --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  sips -z "$((s * 2))" "$((s * 2))" "$ROOT/packaging/icon.png" --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/AppIcon.icns"

if [ -n "${SIGN_IDENTITY:-}" ]; then
  codesign --force --options runtime --timestamp \
    --entitlements "$HERE/entitlements.plist" --sign "$SIGN_IDENTITY" "$APP"
else
  codesign --force --sign - "$APP"
fi
codesign --verify --verbose "$APP"

DMG="$OUT/veilrig-desktop-$VERSION-macos-universal.dmg"
STAGE="$(mktemp -d)"
cp -R "$APP" "$STAGE/"
ln -s /Applications "$STAGE/Applications"
rm -f "$DMG"
make_dmg() { hdiutil create -volname "Veilrig" -srcfolder "$STAGE" -ov -format UDZO "$@" "$DMG"; }
if ! make_dmg; then
  # The automatic size estimate can come out too small for a large app ("No space left on
  # device" while copying into the image). Detach any half-made volume, give it room, retry.
  hdiutil detach /Volumes/Veilrig -force >/dev/null 2>&1 || true
  need="$(du -sm "$STAGE" | cut -f1)"
  rm -f "$DMG"
  make_dmg -size "$((need * 2 + 100))m"
fi
if [ -n "${SIGN_IDENTITY:-}" ]; then
  codesign --force --timestamp --sign "$SIGN_IDENTITY" "$DMG"
fi
# The same app as a zip, which is what the in-app updater downloads.
ditto -c -k --keepParent "$APP" "$OUT/veilrig-desktop-$VERSION-macos-universal.app.zip"
echo "$DMG"
