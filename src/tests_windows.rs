//! End-to-end tests of the Windows safety promises with real archives built by Python's standard library and 7-Zip.
//! Compared on existence and content, never on path text: the runner's temp folder may be an 8.3 short path.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use crate::extract::ExtractRequest;
use crate::queue::{Answer, JobState, Prompt};
use crate::safety::ExpansionLimit;
use crate::settings::{FolderMode, Settings};
use crate::test_support::*;

/// The Mark of the Web that a browser puts on a download from the internet.
const ZONE_MARK: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";

/// Quiet settings with the given folder mode.
fn settings_with(mode: FolderMode) -> Settings {
    Settings {
        folder_mode: mode,
        ..quiet_settings()
    }
}

/// Runs a Python `script` in `root/quelle` that builds the test archive.
fn python_archive(root: &Path, script: &str) {
    tool("python", &root.join("quelle"), &["-I", "-c", script]);
}

/// Sorted names of the items directly inside `directory`.
fn names_in(directory: &Path) -> Vec<OsString> {
    let mut names: Vec<OsString> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    names
}

/// The alternate data stream that holds the Mark of the Web of `path`.
fn zone_stream(path: &Path) -> PathBuf {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    PathBuf::from(stream)
}

/// Bomb limits low enough for test archives: 1 MiB and 10 times the archive size.
fn low_limit() -> ExpansionLimit {
    ExpansionLimit {
        min_bytes: 1024 * 1024,
        max_ratio: 10,
        ..ExpansionLimit::default()
    }
}

/// Pins that a zip and a gzipped tar with a folder and two files unpack with the right content.
#[test]
fn zip_and_tar_gz_unpack() {
    let root = workspace("zip-und-tar");
    let source = root.join("quelle");
    fs::create_dir_all(source.join("projekt")).unwrap();
    fs::write(source.join("projekt/a.txt"), "eins").unwrap();
    fs::write(source.join("projekt/b.txt"), "zwei").unwrap();
    python_archive(
        &root,
        r"
import tarfile, zipfile
with zipfile.ZipFile('paket.zip', 'w') as archive:
    for name in ('projekt', 'projekt/a.txt', 'projekt/b.txt'):
        archive.write(name)
with tarfile.open('paket.tar.gz', 'w:gz') as archive:
    archive.add('projekt')
",
    );
    for name in ["paket.zip", "paket.tar.gz"] {
        let destination = root.join(format!("ziel-{name}"));
        fs::create_dir_all(&destination).unwrap();
        let path = done_path(run_job(source.join(name), destination, quiet_settings(), no_prompt));
        assert_eq!(fs::read_to_string(path.join("a.txt")).unwrap(), "eins", "{name}");
        assert_eq!(fs::read_to_string(path.join("b.txt")).unwrap(), "zwei", "{name}");
    }
}

/// Pins that backslash, drive and absolute names land inside the destination and are counted as rewritten.
#[test]
fn backslash_and_drive_names_stay_inside() {
    let root = workspace("flucht");
    // Python turns `\` into `/` in the constructor, so the names are set afterwards.
    python_archive(
        &root,
        r"
import zipfile
with zipfile.ZipFile('flucht.zip', 'w') as archive:
    for name in (r'..\..\flucht.txt', r'C:\flucht2.txt', '/abs.txt', 'ok.txt'):
        info = zipfile.ZipInfo('x')
        info.filename = name
        archive.writestr(info, b'x')
",
    );
    let archive = root.join("quelle/flucht.zip");
    // Without the backslash name in the file the test would prove nothing.
    let stored = fs::read(&archive).unwrap();
    let escape = br"..\..\flucht.txt";
    assert!(
        stored.windows(escape.len()).any(|part| part == escape),
        "name missing in archive"
    );

    let before = names_in(&root);
    let (state, report) = run_job_report(archive, root.join("ziel"), settings_with(FolderMode::Always), no_prompt);
    let path = done_path(state);
    assert_eq!(names_in(&root), before, "nothing may appear next to the destination");
    assert_eq!(report.unwrap().rewritten_paths, 3);
    for name in ["flucht.txt", "abs.txt", "ok.txt"] {
        assert!(path.join(name).is_file(), "{name}");
    }
    assert!(path.join("C_").join("flucht2.txt").is_file());
}

/// Pins that reserved device names and stream names are rewritten and that trailing dots are dropped.
#[test]
fn reserved_and_stream_names_are_rewritten() {
    let root = workspace("reserviert");
    python_archive(
        &root,
        r"
import zipfile
with zipfile.ZipFile('namen.zip', 'w') as archive:
    for name in ('NUL', 'con.txt', 'a.txt:strom', 'punkt.'):
        info = zipfile.ZipInfo('x')
        info.filename = name
        archive.writestr(info, b'x')
",
    );
    let (state, report) = run_job_report(
        root.join("quelle/namen.zip"),
        root.join("ziel"),
        settings_with(FolderMode::Always),
        no_prompt,
    );
    let path = done_path(state);
    for name in ["_NUL", "_con.txt", "a.txt_strom", "punkt"] {
        assert!(path.join(name).is_file(), "{name}");
    }
    assert_eq!(report.unwrap().rewritten_paths, 4);
}

/// Pins that a symlink entry is not created but counted, while the regular file next to it arrives.
#[test]
fn symlink_entries_are_skipped_and_reported() {
    let root = workspace("symlink");
    python_archive(
        &root,
        r"
import tarfile, io
with tarfile.open('mix.tar', 'w') as archive:
    data = tarfile.TarInfo('datei.txt')
    data.size = 5
    archive.addfile(data, io.BytesIO(b'hallo'))
    link = tarfile.TarInfo('verweis')
    link.type = tarfile.SYMTYPE
    link.linkname = 'datei.txt'
    archive.addfile(link)
",
    );
    let (state, report) = run_job_report(
        root.join("quelle/mix.tar"),
        root.join("ziel"),
        settings_with(FolderMode::Always),
        no_prompt,
    );
    let path = done_path(state);
    assert_eq!(fs::read_to_string(path.join("datei.txt")).unwrap(), "hallo");
    assert!(
        fs::symlink_metadata(path.join("verweis")).is_err(),
        "no link may be created"
    );
    assert_eq!(report.unwrap().skipped_symlinks, 1);
}

/// Pins that a junction already in the destination is never written through: the item gets a new name.
#[test]
fn junctions_are_never_written_through() {
    let root = workspace("junction-ende");
    let outside = root.join("draussen");
    fs::create_dir_all(&outside).unwrap();
    make_junction(&root.join("ziel/tuer"), &outside);
    python_archive(
        &root,
        r"
import zipfile
with zipfile.ZipFile('tuer.zip', 'w') as archive:
    archive.writestr('tuer/x.txt', b'x')
",
    );
    let state = run_job(
        root.join("quelle/tuer.zip"),
        root.join("ziel"),
        settings_with(FolderMode::Never),
        no_prompt,
    );
    assert!(matches!(state, JobState::Done { had_errors: false, .. }));
    assert_eq!(fs::read_to_string(root.join("ziel/tuer-1/x.txt")).unwrap(), "x");
    assert_eq!(
        fs::read_dir(&outside).unwrap().count(),
        0,
        "nothing may land behind the junction"
    );
}

/// Pins that a hard link to a file earlier in the same archive works.
#[test]
fn hardlinks_inside_the_archive_work() {
    let root = workspace("hardlink-innen");
    python_archive(
        &root,
        r"
import tarfile, io
with tarfile.open('ok.tar', 'w') as archive:
    folder = tarfile.TarInfo('ordner')
    folder.type = tarfile.DIRTYPE
    archive.addfile(folder)
    first = tarfile.TarInfo('ordner/a.txt')
    first.size = 5
    archive.addfile(first, io.BytesIO(b'hallo'))
    second = tarfile.TarInfo('ordner/b.txt')
    second.type = tarfile.LNKTYPE
    second.linkname = 'ordner/a.txt'
    archive.addfile(second)
",
    );
    let path = done_path(run_job(
        root.join("quelle/ok.tar"),
        root.join("ziel"),
        settings_with(FolderMode::Always),
        no_prompt,
    ));
    for name in ["a.txt", "b.txt"] {
        assert_eq!(
            fs::read_to_string(path.join("ordner").join(name)).unwrap(),
            "hallo",
            "{name}"
        );
    }
}

/// Pins that a hard link aimed at a file outside the archive is not created and leaves that file alone.
#[test]
fn hardlink_to_outside_is_not_created() {
    let root = workspace("hardlink-aussen");
    fs::write(root.join("draussen.txt"), "geheim").unwrap();
    python_archive(
        &root,
        r"
import tarfile, io
with tarfile.open('aus.tar', 'w') as archive:
    data = tarfile.TarInfo('ok.txt')
    data.size = 2
    archive.addfile(data, io.BytesIO(b'ok'))
    link = tarfile.TarInfo('link.txt')
    link.type = tarfile.LNKTYPE
    link.linkname = r'..\..\draussen.txt'
    archive.addfile(link)
",
    );
    let state = run_job(
        root.join("quelle/aus.tar"),
        root.join("ziel"),
        settings_with(FolderMode::Always),
        |prompt| {
            assert!(
                matches!(prompt, Prompt::EntryError { .. }),
                "only the failed link may ask"
            );
            Answer::Continue { apply_to_all: true }
        },
    );
    let JobState::Done { path, had_errors: true } = state else {
        panic!("the job must end with a skipped entry");
    };
    assert!(path.join("ok.txt").is_file());
    assert!(!path.join("link.txt").exists(), "the link must not exist");
    assert_eq!(fs::read_to_string(root.join("draussen.txt")).unwrap(), "geheim");
}

/// Pins that an existing file is never overwritten, even when the new name differs only in case.
#[test]
fn existing_files_are_never_overwritten() {
    let root = workspace("nie-ueberschreiben");
    fs::write(root.join("ziel/a.txt"), "alt").unwrap();
    python_archive(
        &root,
        r"
import zipfile
with zipfile.ZipFile('x.zip', 'w') as archive:
    archive.writestr('A.TXT', b'neu')
",
    );
    let state = run_job(
        root.join("quelle/x.zip"),
        root.join("ziel"),
        settings_with(FolderMode::Never),
        no_prompt,
    );
    done_path(state);
    assert_eq!(fs::read_to_string(root.join("ziel/a.txt")).unwrap(), "alt");
    assert_eq!(fs::read_to_string(root.join("ziel/A-1.TXT")).unwrap(), "neu");
    assert_eq!(names_in(&root.join("ziel")), ["A-1.TXT", "a.txt"]);
}

/// Pins that an AES encrypted zip asks for the password again after a wrong one.
#[test]
fn encrypted_zip_asks_for_the_password() {
    let root = workspace("passwort");
    let source = root.join("quelle");
    fs::write(source.join("geheim.txt"), "inhalt").unwrap();
    tool(
        "7z",
        &source,
        &["a", "-tzip", "-mem=AES256", "-pgeheim", "tresor.zip", "geheim.txt"],
    );
    let mut asked = Vec::new();
    let state = run_job(
        source.join("tresor.zip"),
        root.join("ziel"),
        quiet_settings(),
        |prompt| {
            let Prompt::Password { wrong } = prompt else {
                panic!("only the password may be asked");
            };
            asked.push(*wrong);
            let text = if *wrong { "geheim" } else { "falsch" };
            Answer::Password {
                text: text.to_string(),
                apply_to_all: false,
            }
        },
    );
    assert_eq!(asked, [false, true]);
    assert_eq!(fs::read_to_string(done_path(state)).unwrap(), "inhalt");
}

/// Pins that a file name with umlauts survives a 7z archive unchanged.
#[test]
fn unicode_names_survive() {
    let root = workspace("unicode");
    let source = root.join("quelle");
    fs::write(source.join("Größe.txt"), "inhalt").unwrap();
    tool("7z", &source, &["a", "grosse.7z", "Größe.txt"]);
    let path = done_path(run_job(
        source.join("grosse.7z"),
        root.join("ziel"),
        quiet_settings(),
        no_prompt,
    ));
    assert_eq!(fs::read_to_string(path).unwrap(), "inhalt");
    assert_eq!(names_in(&root.join("ziel")), [OsString::from("Größe.txt")]);
}

/// Pins that the Mark of the Web of the archive is copied onto the extracted file.
#[test]
fn zone_identifier_is_carried_over() {
    let root = workspace("zone");
    python_archive(
        &root,
        r"
import zipfile
with zipfile.ZipFile('markiert.zip', 'w') as archive:
    archive.writestr('datei.txt', b'x')
",
    );
    let archive = root.join("quelle/markiert.zip");
    fs::write(zone_stream(&archive), ZONE_MARK).unwrap();
    let path = done_path(run_job(archive, root.join("ziel"), quiet_settings(), no_prompt));
    assert_eq!(fs::read(zone_stream(&path)).unwrap(), ZONE_MARK);
}

/// Pins that stopping a bomb in direct mode removes only what the job created and keeps the user's file.
#[test]
fn stopping_a_bomb_removes_only_own_items() {
    let root = workspace("bombe");
    let source = root.join("quelle");
    fs::write(root.join("ziel/meins.txt"), "mine").unwrap();
    fs::write(source.join("erst.txt"), "klein").unwrap();
    python_archive(
        &root,
        r"
import tarfile
with open('nullen.bin', 'wb') as output:
    output.write(bytes(8 * 1024 * 1024))
with tarfile.open('zwei.tar.gz', 'w:gz') as archive:
    archive.add('erst.txt')
    archive.add('nullen.bin')
",
    );
    let request = ExtractRequest {
        archive: source.join("zwei.tar.gz"),
        destination: root.join("ziel"),
        settings: settings_with(FolderMode::Never),
        expansion_limit: low_limit(),
    };
    let mut asked = 0;
    let (state, _) = run_request(
        request,
        |prompt| {
            assert!(matches!(prompt, Prompt::LargeExpansion { .. }), "only the bomb may ask");
            asked += 1;
            Answer::Stop
        },
        JOB_TIMEOUT,
    );
    assert!(matches!(state, JobState::Cancelled));
    assert_eq!(asked, 1);
    assert_eq!(names_in(&root.join("ziel")), ["meins.txt"]);
    assert_eq!(fs::read_to_string(root.join("ziel/meins.txt")).unwrap(), "mine");
}
