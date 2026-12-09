#!/bin/bash
# Builds Unpackr-<version>.dmg with the app and an Applications shortcut to drag it onto.
# Usage: ./make-dmg.sh   (UNPACKR_BIN is passed through to make-app.sh)
set -euo pipefail

APP_DIR="$(cd "$(dirname "$0")" && pwd)"
cd "$APP_DIR"
./make-app.sh
VERSION="$(sed -nE 's/^version = "(.*)"/\1/p' Cargo.toml | head -1)"
DMG="$APP_DIR/Unpackr-$VERSION.dmg"

STAGE="$(mktemp -d "${TMPDIR:-/tmp}/unpackr-dmg.XXXXXX")"
ditto Unpackr.app "$STAGE/Unpackr.app"
ln -s /Applications "$STAGE/Applications"
rm -f "$DMG"
# hdiutil occasionally reports "Resource busy" on CI machines. Three attempts cover that.
for attempt in 1 2 3; do
  hdiutil create -volname "Unpackr" -srcfolder "$STAGE" -fs HFS+ -format UDZO "$DMG" && break
  [ "$attempt" = 3 ] && exit 1
  sleep 5
done
rm -rf "$STAGE"
hdiutil verify -quiet "$DMG"
echo "Done: $DMG"
