#!/bin/bash
# Baut Unpackr-<version>.dmg mit der App und einem Verweis auf /Programme zum Hineinziehen.
# Aufruf: ./make-dmg.sh   (UNPACKR_BIN wird an make-app.sh durchgereicht)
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
# hdiutil meldet auf CI-Rechnern gelegentlich "Resource busy". Drei Versuche fangen das ab.
for attempt in 1 2 3; do
  hdiutil create -volname "Unpackr" -srcfolder "$STAGE" -fs HFS+ -format UDZO "$DMG" && break
  [ "$attempt" = 3 ] && exit 1
  sleep 5
done
rm -rf "$STAGE"
hdiutil verify -quiet "$DMG"
echo "Fertig: $DMG"
