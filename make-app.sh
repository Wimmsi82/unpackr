#!/bin/bash
# Builds Unpackr.app: release binary, icon, Info.plist and a local signature.
# Run from any folder: ./make-app.sh
set -euo pipefail

APP_DIR="$(cd "$(dirname "$0")" && pwd)"
BUNDLE="$APP_DIR/Unpackr.app"
BUILD_DIR="$APP_DIR/target/macapp"

cd "$APP_DIR"
# UNPACKR_BIN takes a prebuilt binary, e.g. the universal binary from CI.
BIN="${UNPACKR_BIN:-$APP_DIR/target/release/unpackr}"
if [ -z "${UNPACKR_BIN:-}" ]; then
  cargo build --release --offline
fi
VERSION="$(sed -nE 's/^version = "(.*)"/\1/p' Cargo.toml | head -1)"

# The bundle is staged outside synced folders.
# iCloud adds Finder attributes to bundles in Documents, and codesign refuses to sign them.
STAGE="$(mktemp -d "${TMPDIR:-/tmp}/unpackr-app.XXXXXX")"
STAGED="$STAGE/Unpackr.app"
mkdir -p "$BUILD_DIR" "$STAGED/Contents/MacOS" "$STAGED/Contents/Resources"
python3 -I "$APP_DIR/macos/make_icon.py" "$BUILD_DIR/Unpackr.icns"
cp "$BIN" "$STAGED/Contents/MacOS/unpackr"
cp "$APP_DIR/macos/Info.plist" "$STAGED/Contents/Info.plist"
# The version comes from Cargo.toml so app and release never diverge.
plutil -replace CFBundleShortVersionString -string "$VERSION" "$STAGED/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$VERSION" "$STAGED/Contents/Info.plist"
cp "$BUILD_DIR/Unpackr.icns" "$STAGED/Contents/Resources/Unpackr.icns"
printf 'APPL????' > "$STAGED/Contents/PkgInfo"

# Without a signature, macOS on Apple silicon won't run a modified binary. "-" is an ad-hoc signature without a developer account.
codesign --force --sign - "$STAGED"
codesign --verify --strict "$STAGED"

rm -rf "$BUNDLE"
ditto "$STAGED" "$BUNDLE"
rm -rf "$STAGE"
echo "Done: $BUNDLE"
