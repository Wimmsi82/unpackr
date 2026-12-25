# Architecture

Unpackr is a single-binary app for macOS and Windows: an egui window on the main thread, one worker
thread that extracts archives, and libarchive doing the actual decoding. On macOS that is the system
libarchive; on Windows it is a copy built with vcpkg and linked statically (`build.rs`, `vcpkg.json`).
The Windows version is built in CI but not released yet. Everything that differs per operating system
sits in the platform layer (`platform.rs`); the rest of the code is shared.

## The path of an archive

```
Finder / drag & drop / CLI argument
        │
        ▼
  app.rs ── add_archives() ──► queue.rs ── worker thread ──► extract.rs::run()
     ▲                              │                              │
     │   progress, prompts          │                              ▼
     └──────── channels ◄───────────┘                       unpacker.rs
                                                                   │  reads entries via
                                                                   ▼
                                                            libarchive.rs (FFI)
                                                                   │  writes files via
                                                                   ▼
                                                            safe_paths.rs
```

1. **Intake.** `main.rs` parses arguments, `finder_open.rs` receives files that Finder sends as
   Apple Events ("Open With", double-click, drop on the Dock icon). Both end in `App::add_archives`.
   On Windows there are no Apple Events; files dropped on the exe arrive as arguments.
2. **Queue.** `queue.rs` owns one worker thread. Jobs go in over a channel; progress, password and
   encoding prompts come back over another channel, answers go back over a third. The UI never blocks.
3. **Job.** `extract.rs::run` checks the destination and, unless the folder mode is "never", creates a
   hidden work folder inside it (`.UnpackrTemp…`, see `placement.rs`). It runs the unpacker, moves the
   result into place, sets dates and, depending on the settings, moves the archive to the Trash and
   reveals the result in Finder.
4. **Unpacking.** `unpacker.rs` walks the archive entry by entry. Every path it writes to or links
   from goes through `safe_paths.rs` first: `../` and absolute names are refused, symlinked folders on
   the way are refused, and files are created with `O_EXCL` (`CREATE_NEW` on Windows), so nothing existing is overwritten. The
   tests `entries_cannot_escape_the_destination` and `hardlinks_cannot_escape_through_symlinks` pin
   this. Data is copied block by block, holes in sparse files stay holes. Hard links
   that carry the file content themselves (cpio "newc") are filled after linking. If a damaged archive cannot be
   read any further, the user can keep the items extracted so far. While it works, the
   unpacker also fills a `SafetyReport` (`safety.rs`): rewritten paths, symlinks pointing outside (judged
   with `canonicalize` after the last entry, so link chains count), hard links refused by policy,
   executables and skipped special files. The archive bomb guard (`unpacker/guard.rs`) asks when the
   logical output (holes included) passes 1 GiB and 100 times the archive size, again after every further
   tenfold growth, and once past a million entries. "Stop" removes what the job created. The report
   travels with the job to the window.
5. **Placement.** By default one top-level item is placed directly and several items get a folder
   named after the archive (`formats.rs::archive_base_name`). The folder mode setting can change this to
   "always" or "never". Name clashes get a `-1`, `-2` suffix.

## Modules

| File | Responsibility |
|---|---|
| `main.rs` | Entry point, command-line arguments, window setup |
| `app.rs` | Window state: tabs, settings, job list |
| `ui_tasks.rs` | "Extract" tab: drop area, job list, password and encoding prompts |
| `ui_settings.rs` | Settings tabs: formats, extraction, advanced |
| `finder_open.rs` | Receives files from Finder via the app delegate |
| `queue.rs` | Worker thread, job states, channels between UI and worker |
| `extract.rs` | One job end to end: destination, temp folder, placement, trash, Finder |
| `unpacker.rs` | Reads entries and writes files, directories and links safely |
| `unpacker/names.rs` | Entry name decoding, sanitizing, mapping top-level names to free ones |
| `unpacker/links.rs` | Symlinks and hard links, the outside-link check after extraction, cleanup after a stop |
| `unpacker/guard.rs` | Archive-bomb guard: logical size, regrowth and entry count prompts |
| `unpacker/failures.rs` | User-facing error texts and the failed-entry prompt |
| `unpacker/split.rs` | Joining plain split files (`.001`, `.002`) |
| `libarchive.rs` | Thin safe wrapper around libarchive (system `libarchive.2.dylib` on macOS, static library on Windows) |
| `libarchive/ffi.rs` | Raw libarchive declarations: constants, handle types and the `extern "C"` block |
| `platform.rs` | Platform layer: re-exports `platform/macos.rs` or `platform/windows.rs` behind one set of functions |
| `platform/macos.rs` | macOS: home and settings paths, Trash, Finder, quarantine flag, legacy character sets, path bytes |
| `platform/windows.rs` | Windows: known folders, Recycle Bin, Explorer, `Zone.Identifier` stream, file identity, no-replace rename, wide paths |
| `win_names.rs` | Windows-safe entry names: backslashes, drive letters, reserved device names, `:` streams. Pure functions, tested on every system, used only on Windows |
| `safe_paths.rs` | Path sanitizing and no-overwrite file creation |
| `safety.rs` | Safety report counters and summary line, archive-bomb limits, pure link and name checks, size text |
| `placement.rs` | Temp folders, unique names, dates, and the calls into the platform layer for Trash, Finder and the origin mark |
| `formats.rs` | Supported formats, archive base names, multi-part volumes |
| `encoding.rs` | File-name encodings (legacy sets via the platform layer, CoreFoundation on macOS; none on Windows), with a simple detector |
| `settings.rs` | Settings, defaults and the `key=value` settings file |
| `test_support.rs` | Helpers shared by the end-to-end tests of every platform |
| `tests.rs` | End-to-end tests with real archives made by macOS tools |
| `tests_lost_files.rs` | End-to-end tests against losing files, on every platform, archives built byte by byte |
| `tests_windows.rs` | End-to-end tests of the Windows safety promises, archives made with Python and 7-Zip |

## Where to start

- A format does not open: `formats.rs` (is it listed?) and `libarchive.rs::ArchiveReader::open`
  (is the format enabled?).
- A file lands in the wrong place: `extract.rs` and `placement.rs`.
- Anything about path safety: `safe_paths.rs` and its callers in `unpacker.rs`. Keep the tests in
  `tests.rs` (`entries_cannot_escape_the_destination`) green.
- UI text and layout: `ui_tasks.rs`, `ui_settings.rs`.

## Building and releasing

See the README. In short: `cargo test --release`, `./make-dmg.sh`, and `./release.sh` to publish a
new version through GitHub Actions. The Windows job `release-windows` in `.github/workflows/ci.yml`
is meant to add a ZIP with the exe to the same release. It has not run on a tag yet.
