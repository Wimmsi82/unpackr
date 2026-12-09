#!/bin/bash
# Bumps the patch version in Cargo.toml, commits, tags and pushes.
# The tag starts the release workflow. Tags are never overwritten; each release gets a new number.
# Usage: ./release.sh            (0.1.0 -> 0.1.1)
#         ./release.sh 0.2.0      (fixed version)
set -euo pipefail

cd "$(dirname "$0")"
if [ -n "$(git status --porcelain)" ]; then
  echo "Working tree not clean, commit first." >&2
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
  echo "Tag v$NEXT already exists." >&2
  exit 1
fi

# Only the first version line belongs to [package]; the others sit under dependencies.
sed -i '' -E "1,/^version = /s/^version = \".*\"/version = \"$NEXT\"/" Cargo.toml
cargo update --offline -p unpackr --precise "$NEXT" >/dev/null 2>&1 || cargo build --release --offline >/dev/null
cargo test --release --offline

git add Cargo.toml Cargo.lock
git commit -m "Release v$NEXT"
git tag "v$NEXT"
git push origin HEAD "v$NEXT"
echo "v$CURRENT -> v$NEXT pushed. Release run: gh run list --limit 1"
