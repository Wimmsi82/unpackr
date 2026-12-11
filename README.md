<p align="center"><img src="docs/icon.png" width="128" alt="Unpackr icon"></p>

# Unpackr

A small, fast archive extractor for macOS and Windows, written in Rust. The Windows version is built but not released yet, see [Windows](#windows).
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
Extraction is done by libarchive: the one that ships with macOS, or on Windows a copy built with vcpkg and linked statically.
On Windows, XAR is not available.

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
  the archive. Tests pin each case. Symlinks that point outside are created as stored and reported. On Windows, symlinks are not created at all.
- Existing files are never overwritten; name clashes get a `-1`, `-2` suffix.
- A partly written file is deleted instead of left behind.
- The macOS quarantine flag of the archive is carried over to extracted files. On Windows the `Zone.Identifier` stream of the archive takes that role.
- setuid, setgid and sticky bits from the archive are dropped.

## Windows

Status: the Windows version is built in CI but **has not been released**. No release contains it yet, so there is no
download. Once one does, it will be a ZIP with `Unpackr.exe` and the license texts of the bundled C libraries. One file, no installer,
x64 only.

**Untested on real Windows.** The maintainer has no Windows machine. The Windows version passes its automated tests
on GitHub's Windows runner, but nobody has started the exe and used the window by hand. Expect rough edges. If you try
it, please open an issue and say what worked and what did not.

- The exe is not signed. SmartScreen will warn on the first start ("Windows protected your PC"). Choose **More info**, then **Run anyway**.
- Symlinks in an archive are skipped and counted in the safety report ("symlinks skipped"). Hard links inside the archive still work.
- Names are rewritten so they stay valid and inside the destination: `\` counts as a path separator, `:` becomes `_`
  (so a drive letter such as `C:` turns into `C_`), and reserved names such as `NUL` or `con.txt` get a `_` prefix. The report counts these as rewritten paths.
- Unix permissions do not exist on Windows. Files with an executable extension (such as `.exe`, `.bat`, `.ps1`) count as executables in the report.
- The character encoding for old archives cannot be chosen. Windows decodes the names (the Advanced tab says so).
- "Move archive to Recycle Bin" is set up to ask before it deletes for good on drives without a Recycle Bin (network shares, USB sticks), not to delete silently. That has not been checked by hand yet. It is not a promise that Unpackr never deletes for good.
- Files are passed as arguments: drag them onto the window or onto the exe, or use the file dialog. There is no "Open With" registration.
- Unpackr does not look into file contents. Shortcut and library files in an extracted folder (for example `.url`, `.library-ms`,
  `desktop.ini`) can point to a network path, and Explorer may contact that server when it shows the folder. Be careful with
  extracted folders from sources you do not trust.

Build on Windows (Rust stable, MSVC toolchain and vcpkg installed). The manifest `vcpkg.json` pins the libarchive port:

```powershell
vcpkg install --triplet x64-windows-static --x-install-root vcpkg_installed
$env:UNPACKR_LIB_DIR = "$PWD\vcpkg_installed\x64-windows-static\lib"
cargo build --release
```

## Build

Requires Rust (stable). On macOS you also need the system libarchive; for Windows see above. For a tour of the code, start with [ARCHITECTURE.md](ARCHITECTURE.md).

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
publishes it as a GitHub release. A second job, `release-windows`, is meant to add the Windows ZIP to the same
release. It has not run on a tag yet, so that upload is untested.

## Status

macOS is released. The Windows version is built in CI, has never been run by hand on a real Windows machine (see [Windows](#windows)) and is not released.

## License

MIT, see [LICENSE](LICENSE). Unpackr links against the system libarchive on macOS (BSD 2-Clause). The Windows build links libarchive and its
compression libraries statically; their license texts go into `THIRD-PARTY-LICENSES.txt` next to the exe.
