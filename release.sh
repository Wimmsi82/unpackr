#!/bin/bash
# Zählt die Patch-Version in Cargo.toml hoch, committet, setzt den Tag und pusht.
# Der Tag startet den Release-Workflow. Tags werden nie überschrieben, jede Auslieferung bekommt eine neue Nummer.
# Aufruf: ./release.sh            (0.1.0 -> 0.1.1)
#         ./release.sh 0.2.0      (feste Version)
set -euo pipefail

cd "$(dirname "$0")"
if [ -n "$(git status --porcelain)" ]; then
  echo "Arbeitsbaum nicht sauber, erst committen." >&2
  exit 1
fi

CURRENT="$(sed -nE 's/^version = "(.*)"/\1/p' Cargo.toml | head -1)"
if [ $# -ge 1 ]; then
  NEXT="$1"
else
  IFS=. read -r MAJOR MINOR PATCH <<< "$CURRENT"
  NEXT="$MAJOR.$MINOR.$((PATCH + 1))"
fi
if git rev-parse -q --verify "refs/tags/v$NEXT" >/dev/null; then
  echo "Tag v$NEXT existiert schon." >&2
  exit 1
fi

# Nur die erste version-Zeile gehört zu [package], die übrigen stehen bei Abhängigkeiten.
sed -i '' -E "1,/^version = /s/^version = \".*\"/version = \"$NEXT\"/" Cargo.toml
cargo update --offline -p unpackr --precise "$NEXT" >/dev/null 2>&1 || cargo build --release --offline >/dev/null
cargo test --release --offline

git add Cargo.toml Cargo.lock
git commit -m "Release v$NEXT"
git tag "v$NEXT"
git push origin HEAD "v$NEXT"
echo "v$CURRENT -> v$NEXT gepusht. Release-Lauf: gh run list --limit 1"
