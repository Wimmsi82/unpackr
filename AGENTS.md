# AGENTS.md — Unpackr

Public open-source repo (github.com/Wimmsi82/unpackr). Rust, egui, macOS, system libarchive via FFI.

## Conventions (project exception to the global German-comment rule)
- All code comments, doc comments, commit messages and docs are **English**. Decided by Bernhard on 2026-12-09.
- Every file starts with a `//!` module doc: what the file is for, in one or two sentences.
- Every function outside the raw `extern "C"` block has a `///` doc: purpose, return value, special cases.
- Inline comments explain *why* (security checks, libarchive/macOS quirks, deliberate limits), never *what*.
- Identifiers stay English. No banner comments, no emojis, no "changed/new" comments.
- Limits: function ≤ 50 lines, ≤ 4 parameters, ≤ 3 nesting levels, file ≤ 400 lines (tests may be longer).
- `cargo clippy --release -- -W clippy::pedantic` should be clean; deliberate exceptions get `#[allow(...)]` with a one-line reason.

## Commands
- Test: `cargo test --release`
- App bundle: `./make-app.sh`, disk image: `./make-dmg.sh`
- Release: `./release.sh` (bumps patch version, tests, commits, tags, pushes). Never move or reuse a tag.

## Layout
See `ARCHITECTURE.md`. Open items: `STATUS.md` (local only, gitignored). `_intern/` is local and must never be committed.
