<p align="center"><img src="docs/icon.png" width="128" alt="Unpackr icon"></p>

# Unpackr

A small, fast archive extractor for macOS, written in Rust.
Drop an archive on the window (or use "Open With" in Finder) and Unpackr extracts it next to the original.

<p align="center"><img src="docs/screenshot.png" width="600" alt="Unpackr window with two finished jobs and their safety reports"></p>

## Install

Download `Unpackr-<version>.dmg` from the [Releases](https://github.com/wimmsi82/unpackr/releases) page, open it and drag Unpackr into
Applications. Works on Apple silicon and Intel Macs, macOS 11 or later.

Unpackr is not notarized by Apple yet, so macOS blocks the first launch. Try to open it once, then
open **System Settings → Privacy & Security** and click **Open Anyway**. Alternatively, in Terminal:

```bash
xattr -dr com.apple.quarantine /Applications/Unpackr.app
```

## Formats

ZIP (including password-protected ZIP), 7z, TAR, TAR.GZ / TGZ, TAR.BZ2, TAR.XZ, GZ, BZ2, XZ, RAR, RAR5,
CAB, ISO 9660, XAR, LHA/LZH, CPIO, AR, WARC, and split archives (`.001`, `.z01`, ...).
Extraction is done by the libarchive that ships with macOS.

Not yet supported: password-protected 7z and RAR, StuffIt, ACE, ARJ, and other legacy formats.

## What makes it different

Most extractors unpack and say "done". Unpackr also tells you what the archive tried to do.

**Safety report.** Every finished job shows one line, for example:

```
1,204 items · nothing flagged
12 items · 3 executables · 2 paths rewritten to stay inside · 1 link points outside
```

It counts what Unpackr saw while extracting:

- paths with `../` or a leading `/` that were rewritten to stay inside the destination
- symlinks that resolve to a place outside the extracted content (dangling links are judged by their text)
- hard links that were refused because they pointed behind a symlink or at something that is not a file
- device files, FIFOs and sockets that were skipped
- files with an execute bit (informational)

"Nothing flagged" means none of these counters fired. The report covers paths and links only. It is not a
malware scan: Unpackr does not look into file contents.

**Archive-bomb guard.** If the output grows past 1 GiB and past 100 times the size of the archive,
Unpackr stops and asks before it continues, and asks again each time the output grows tenfold. Holes in
sparse files count. An archive with more than a million entries triggers the same question.

## Safety

- Unpackr never writes outside the destination because of `../`, absolute paths, symlinks or hard links in
  the archive. Tests pin each case. Symlinks that point outside are created as stored and reported.
- Existing files are never overwritten; name clashes get a `-1`, `-2` suffix.
- A partly written file is deleted instead of left behind.
- The macOS quarantine flag of the archive is carried over to extracted files.
- setuid, setgid and sticky bits from the archive are dropped.

## Build

Requires Rust (stable) and macOS. For a tour of the code, start with [ARCHITECTURE.md](ARCHITECTURE.md).

```bash
cargo test --release
./make-app.sh        # builds Unpackr.app with an ad-hoc signature
```

Disk image with the app and an Applications shortcut:

```bash
./make-dmg.sh        # writes Unpackr-<version>.dmg
```

Benchmark (creates ~300 MB of test archives in the temp folder):

```bash
cargo test --release bench_extraction -- --ignored --nocapture
```

## Releasing

Every release gets a new version number; tags are never moved. From a clean working tree:

```bash
./release.sh          # 0.1.0 -> 0.1.1, runs tests, commits, tags and pushes
./release.sh 0.2.0    # or set the version explicitly
```

GitHub Actions then builds a universal binary (Apple silicon and Intel), packs the DMG and
publishes it as a GitHub release.

## Status

macOS only for now. A Windows build is planned.

## License

MIT, see [LICENSE](LICENSE). Unpackr links against the system libarchive (BSD 2-Clause).
