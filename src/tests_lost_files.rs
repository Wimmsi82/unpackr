//! End-to-end tests against losing files, on every platform. The archives are built byte by byte, because the usual
//! tools do not produce these cases and differ between the platforms.

use std::fs;
use std::time::{Duration, SystemTime};

use crate::queue::{Answer, JobState, Prompt};
use crate::settings::{FolderMode, Settings};
use crate::test_support::*;

/// Pins that top-level entries whose names clash all survive: names that differ only in case (the default
/// volumes of macOS and Windows treat them as equal) and an entry stored twice, as `tar -r` does for a newer version.
#[test]
fn clashing_top_level_names_are_all_kept() {
    let root = workspace("gleiche-namen");
    let mut archive = Vec::new();
    for (name, content) in [("a.txt", "one"), ("a.txt", "two"), ("A.TXT", "three")] {
        archive.extend(tar_header(name, content.len(), b'0'));
        archive.extend(content.as_bytes());
        pad_to_block(&mut archive);
    }
    archive.extend(vec![0u8; 1024]);
    fs::write(root.join("quelle/doppelt.tar"), archive).unwrap();

    let path = done_path(run_job(
        root.join("quelle/doppelt.tar"),
        root.join("ziel"),
        quiet_settings(),
        no_prompt,
    ));
    let mut contents: Vec<String> = fs::read_dir(&path)
        .unwrap()
        .map(|item| fs::read_to_string(item.unwrap().path()).unwrap())
        .collect();
    contents.sort();
    assert_eq!(contents, ["one", "three", "two"]);
}

/// One entry of a "newc" cpio archive: a regular file with `links` hard links and date 1000. Entries with
/// the same `inode` are links to one file.
fn cpio_entry(name: &str, inode: usize, links: usize, content: &[u8]) -> Vec<u8> {
    let fields = [
        inode,
        0o100_644,
        0,
        0,
        links,
        1000,
        content.len(),
        0,
        0,
        0,
        0,
        name.len() + 1,
        0,
    ]
    .map(|field: usize| format!("{field:08X}"));
    let mut entry = format!("070701{}{name}\0", fields.concat()).into_bytes();
    entry.resize(entry.len().next_multiple_of(4), 0);
    entry.extend(content);
    entry.resize(entry.len().next_multiple_of(4), 0);
    entry
}

/// Pins that hard links in a "newc" cpio archive get their content, which is stored with the last link only.
#[test]
fn cpio_hardlinks_get_the_content_of_the_last_link() {
    let root = workspace("cpio-hardlink");
    let mut archive = cpio_entry("d/a", 7, 3, b"");
    archive.extend(cpio_entry("d/b", 7, 3, b""));
    archive.extend(cpio_entry("d/c", 7, 3, b"payload"));
    archive.extend(cpio_entry("TRAILER!!!", 0, 1, b""));
    fs::write(root.join("quelle/links.cpio"), archive).unwrap();

    let path = done_path(run_job(
        root.join("quelle/links.cpio"),
        root.join("ziel"),
        quiet_settings(),
        no_prompt,
    ));
    for name in ["a", "b", "c"] {
        assert_eq!(fs::read_to_string(path.join(name)).unwrap(), "payload", "{name}");
    }
    let modified = fs::metadata(path.join("a")).unwrap().modified().unwrap();
    let expected = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
    assert_eq!(modified, expected, "writing the content must not change the date");
}

/// Pins that "Continue" on a damaged archive keeps the intact files, asks only once and drops the partial file,
/// whether the archive ends inside a file or inside a header. "Stop" still leaves nothing behind.
#[test]
fn continuing_a_damaged_archive_keeps_the_intact_files() {
    // Below libarchive's read-ahead a cut header passes as a normal end, so the intact file must be larger.
    const INTACT: usize = 3 << 20;
    let mut archive = tar_header("gut.bin", INTACT, b'0');
    archive.extend(vec![5u8; INTACT]);
    let header_end = archive.len() + 100;
    archive.extend(tar_header("kaputt.bin", 5000, b'0'));
    archive.extend([7u8; 600]);
    for (case, length) in [("inhalt", archive.len()), ("kopf", header_end)] {
        let root = workspace(&format!("beschaedigt-{case}"));
        fs::write(root.join("quelle/kaputt.tar"), &archive[..length]).unwrap();
        let run = |answer: fn() -> Answer| {
            let mut prompts = 0;
            let state = run_job(
                root.join("quelle/kaputt.tar"),
                root.join("ziel"),
                quiet_settings(),
                |prompt| {
                    assert!(matches!(prompt, Prompt::EntryError { .. }));
                    prompts += 1;
                    answer()
                },
            );
            assert_eq!(prompts, 1, "{case}");
            state
        };
        assert!(matches!(run(|| Answer::Stop), JobState::Cancelled), "{case}");
        assert_eq!(fs::read_dir(root.join("ziel")).unwrap().count(), 0, "{case}");

        let state = run(|| Answer::Continue { apply_to_all: false });
        assert!(matches!(state, JobState::Done { had_errors: true, .. }), "{case}");
        assert!(
            fs::read(root.join("ziel/gut.bin")).unwrap() == vec![5u8; INTACT],
            "{case}"
        );
        assert_eq!(fs::read_dir(root.join("ziel")).unwrap().count(), 1, "{case}");
    }
}

/// Pins that a hard link follows its file when a name clash moved it (`d/a` next to `d/A` on a volume that ignores
/// case): the content reaches the moved file, and the file that took the name first stays as it was.
#[test]
fn hardlinks_follow_a_file_that_was_renamed() {
    for first in ["", "other"] {
        let root = workspace(&format!("link-umbenannt-{}", first.len()));
        let mut archive = cpio_entry("d/A", 1, 1, first.as_bytes());
        archive.extend(cpio_entry("d/a", 7, 2, b""));
        archive.extend(cpio_entry("d/b", 7, 2, b"payload"));
        archive.extend(cpio_entry("TRAILER!!!", 0, 1, b""));
        fs::write(root.join("quelle/links.cpio"), archive).unwrap();
        let path = done_path(run_job(
            root.join("quelle/links.cpio"),
            root.join("ziel"),
            quiet_settings(),
            no_prompt,
        ));
        let mut contents: Vec<String> = fs::read_dir(&path)
            .unwrap()
            .map(|item| fs::read_to_string(item.unwrap().path()).unwrap())
            .collect();
        contents.sort();
        let mut expected = [first, "payload", "payload"];
        expected.sort_unstable();
        assert_eq!(contents, expected);
    }
}

/// A hard link entry in the pax format, the only tar format in which such an entry may carry content.
fn tar_hardlink(name: &str, target: &str, content: &[u8]) -> Vec<u8> {
    let record = b"13 comment=x\n";
    let mut archive = tar_header("pax", record.len(), b'x');
    archive.extend(record);
    pad_to_block(&mut archive);
    let mut header = tar_header(name, content.len(), b'1');
    header[157..157 + target.len()].copy_from_slice(target.as_bytes());
    // The link name goes in after the checksum was computed, so its bytes are added to the sum.
    let sum = header[..148]
        .iter()
        .chain(&header[156..])
        .map(|&byte| u32::from(byte))
        .sum::<u32>()
        + 8 * 32;
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    archive.extend(header);
    archive.extend(content);
    pad_to_block(&mut archive);
    archive
}

/// Pins that the content of a hard link never goes into a file the user made: `X.txt` was refused, the user then
/// creates an empty file of that name, and `Y.txt` is a link to it that carries content.
#[test]
fn hardlink_content_never_goes_into_a_user_file() {
    let root = workspace("link-fremde-datei");
    let mut archive = tar_hardlink("X.txt", "..", b"");
    archive.extend(tar_hardlink("Y.txt", "X.txt", b"evil"));
    archive.extend(vec![0u8; 1024]);
    fs::write(root.join("quelle/mix.tar"), archive).unwrap();
    let user_file = root.join("ziel/X.txt");
    let settings = Settings {
        folder_mode: FolderMode::Never,
        ..quiet_settings()
    };
    let mut prompts = 0;
    run_job(root.join("quelle/mix.tar"), root.join("ziel"), settings, |_| {
        prompts += 1;
        fs::write(&user_file, "").unwrap();
        Answer::Continue { apply_to_all: false }
    });
    assert_eq!(prompts, 2, "both links must be reported");
    assert_eq!(fs::read_to_string(&user_file).unwrap(), "");
    assert!(!root.join("ziel/Y.txt").exists());
}

/// Pins that a damaged archive is reported even if the user already continued after an unrelated error.
#[test]
fn damage_is_reported_after_an_earlier_unrelated_error() {
    const INTACT: usize = 3 << 20;
    let root = workspace("beschaedigt-spaeter");
    // A file "inside" a file is the unrelated error.
    let mut archive = tar_header("datei", 0, b'0');
    archive.extend(tar_header("datei/kind.txt", 0, b'0'));
    archive.extend(tar_header("gut.bin", INTACT, b'0'));
    archive.extend(vec![5u8; INTACT + 100]);
    fs::write(root.join("quelle/kaputt.tar"), archive).unwrap();
    let mut messages = Vec::new();
    let state = run_job(
        root.join("quelle/kaputt.tar"),
        root.join("ziel"),
        quiet_settings(),
        |prompt| {
            if let Prompt::EntryError { message } = prompt {
                messages.push(message.clone());
            }
            Answer::Continue { apply_to_all: false }
        },
    );
    assert!(matches!(state, JobState::Done { had_errors: true, .. }));
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(messages[1].contains("is damaged"), "{messages:?}");
}
