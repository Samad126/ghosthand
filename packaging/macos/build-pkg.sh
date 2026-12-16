#!/usr/bin/env bash
# Builds the CLI installer: a .pkg that puts `ghosthand` in /usr/local/bin.
#
#   build-pkg.sh <version> <path to the (universal) ghosthand binary> <output dir>
#
# SIGN_IDENTITY signs the binary (hardened runtime); INSTALLER_IDENTITY ("Developer ID
# Installer: ...") signs the package. Without them the binary is ad-hoc signed and the .pkg is
# unsigned.
set -euo pipefail

VERSION=${1:?version}
BIN=${2:?path to ghosthand}
OUT=${3:?output dir}

STAGE="$(mktemp -d)"
mkdir -p "$STAGE/bin"
cp "$BIN" "$STAGE/bin/ghosthand"
chmod +x "$STAGE/bin/ghosthand"
if [ -n "${SIGN_IDENTITY:-}" ]; then
  codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" "$STAGE/bin/ghosthand"
else
  codesign --force --sign - "$STAGE/bin/ghosthand"
fi

PKG="$OUT/ghosthand-$VERSION-macos-universal.pkg"
ARGS=(--root "$STAGE" --identifier com.ghosthand.cli --version "$VERSION" --install-location /usr/local)
if [ -n "${INSTALLER_IDENTITY:-}" ]; then
  ARGS+=(--sign "$INSTALLER_IDENTITY")
fi
pkgbuild "${ARGS[@]}" "$PKG"

# The same binary as a plain archive, for people who prefer to put it somewhere themselves.
tar -C "$STAGE/bin" -czf "$OUT/ghosthand-$VERSION-macos-universal.tar.gz" ghosthand
echo "$PKG"
