#!/bin/bash
# Baut Unpackr.app: Release-Programm, Symbol, Info.plist und eine lokale Signatur.
# Aufruf aus beliebigem Ordner: ./make-app.sh
set -euo pipefail

APP_DIR="$(cd "$(dirname "$0")" && pwd)"
BUNDLE="$APP_DIR/Unpackr.app"
BUILD_DIR="$APP_DIR/target/macapp"

cd "$APP_DIR"
# UNPACKR_BIN erlaubt ein fertig gebautes Programm, etwa das Universal-Binary aus der CI.
BIN="${UNPACKR_BIN:-$APP_DIR/target/release/unpackr}"
if [ -z "${UNPACKR_BIN:-}" ]; then
  cargo build --release --offline
fi
VERSION="$(sed -nE 's/^version = "(.*)"/\1/p' Cargo.toml | head -1)"

# Das Paket entsteht in einem Zwischenordner außerhalb synchronisierter Ordner.
# iCloud hängt Finder-Merkmale an Pakete im Dokumente-Ordner, und mit ihnen verweigert codesign die Signatur.
STAGE="$(mktemp -d "${TMPDIR:-/tmp}/unpackr-app.XXXXXX")"
STAGED="$STAGE/Unpackr.app"
mkdir -p "$BUILD_DIR" "$STAGED/Contents/MacOS" "$STAGED/Contents/Resources"
python3 -I "$APP_DIR/macos/make_icon.py" "$BUILD_DIR/Unpackr.icns"
cp "$BIN" "$STAGED/Contents/MacOS/unpackr"
cp "$APP_DIR/macos/Info.plist" "$STAGED/Contents/Info.plist"
# Die Version kommt aus Cargo.toml, damit App und Release nie auseinanderlaufen.
plutil -replace CFBundleShortVersionString -string "$VERSION" "$STAGED/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$VERSION" "$STAGED/Contents/Info.plist"
cp "$BUILD_DIR/Unpackr.icns" "$STAGED/Contents/Resources/Unpackr.icns"
printf 'APPL????' > "$STAGED/Contents/PkgInfo"

# Ohne Signatur startet macOS auf Apple-Chips kein geändertes Programm. "-" ist eine lokale Signatur ohne Entwicklerkonto.
codesign --force --sign - "$STAGED"
codesign --verify --strict "$STAGED"

rm -rf "$BUNDLE"
ditto "$STAGED" "$BUNDLE"
rm -rf "$STAGE"
echo "Fertig: $BUNDLE"
