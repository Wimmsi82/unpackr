//! End-to-end tests of the whole extraction flow with real archives built by the macOS tools.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::extract::ExtractRequest;
use crate::queue::{Answer, JobState, Prompt, Queue};
use crate::safety::{ExpansionLimit, SafetyReport};
use crate::settings::{FolderMode, Settings};

/// How long a test job may run before the test fails as hanging.
const JOB_TIMEOUT: Duration = Duration::from_secs(20);

/// Fresh working folder per test with the subfolders `quelle` (source) and `ziel` (destination).
fn workspace(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("unpackr-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("quelle")).unwrap();
    fs::create_dir_all(root.join("ziel")).unwrap();
    root
}

/// Runs a macOS command line tool in `directory` and fails the test if it exits non-zero.
fn tool(program: &str, directory: &Path, arguments: &[&str]) {
    let status = Command::new(program)
        .current_dir(directory)
        .args(arguments)
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "{program} {arguments:?}: {}",
        String::from_utf8_lossy(&status.stderr)
    );
}

/// Default settings without revealing the result, so tests do not open Finder windows.
fn quiet_settings() -> Settings {
    // Tests must not open Finder windows.
    Settings {
        reveal_item: false,
        ..Settings::default()
    }
}

/// Runs one job through the queue and returns its final state. `answer` responds to prompts.
fn run_job(
    archive: PathBuf,
    destination: PathBuf,
    settings: Settings,
    answer: impl FnMut(&Prompt) -> Answer,
) -> JobState {
    run_job_with_timeout(archive, destination, settings, answer, JOB_TIMEOUT)
}

/// Like [`run_job`] with a custom timeout. Panics if the job is still active when it expires.
fn run_job_with_timeout(
    archive: PathBuf,
    destination: PathBuf,
    settings: Settings,
    answer: impl FnMut(&Prompt) -> Answer,
    timeout: Duration,
) -> JobState {
    let request = ExtractRequest {
        archive,
        destination,
        settings,
        expansion_limit: ExpansionLimit::default(),
    };
    run_request(request, answer, timeout).0
}

/// Like [`run_job`], but also returns the safety report of a successful job.
fn run_job_report(
    archive: PathBuf,
    destination: PathBuf,
    settings: Settings,
    answer: impl FnMut(&Prompt) -> Answer,
) -> (JobState, Option<SafetyReport>) {
    let request = ExtractRequest {
        archive,
        destination,
        settings,
        expansion_limit: ExpansionLimit::default(),
    };
    run_request(request, answer, JOB_TIMEOUT)
}

/// Runs one request through the queue until its job ends. Panics if it is still active after `timeout`.
fn run_request(
    request: ExtractRequest,
    mut answer: impl FnMut(&Prompt) -> Answer,
    timeout: Duration,
) -> (JobState, Option<SafetyReport>) {
    let mut queue = Queue::new(eframe::egui::Context::default());
    queue.add(request);
    let started = Instant::now();
    loop {
        queue.poll();
        let job = &mut queue.jobs[0];
        if let Some(prompt) = job.prompt.take() {
            let id = job.id;
            queue.answer(id, answer(&prompt));
            continue;
        }
        if !job.is_active() {
            let finished = queue.jobs.remove(0);
            return (finished.state, finished.report);
        }
        assert!(started.elapsed() < timeout, "job hangs");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Prompt handler for tests where any prompt is a failure.
fn no_prompt(_: &Prompt) -> Answer {
    panic!("unexpected prompt")
}

/// Returns the result path of a cleanly finished job, panics on any other state.
fn done_path(state: JobState) -> PathBuf {
    match state {
        JobState::Done {
            path,
            had_errors: false,
        } => path,
        JobState::Failed(message) => panic!("failed: {message}"),
        _ => panic!("job did not finish cleanly"),
    }
}

/// Pins that a single top-level item is extracted without a wrapping folder.
#[test]
fn single_top_level_item_gets_no_extra_folder() {
    let root = workspace("solo");
    fs::create_dir_all(root.join("quelle/projekt")).unwrap();
    fs::write(root.join("quelle/projekt/lies.txt"), "hallo").unwrap();
    tool("/usr/bin/zip", &root.join("quelle"), &["-qr", "paket.zip", "projekt"]);

    let path = done_path(run_job(
        root.join("quelle/paket.zip"),
        root.join("ziel"),
        quiet_settings(),
        no_prompt,
    ));
    assert_eq!(path, root.join("ziel/projekt"));
    assert_eq!(fs::read_to_string(path.join("lies.txt")).unwrap(), "hallo");
    assert_eq!(
        fs::read_dir(root.join("ziel")).unwrap().count(),
        1,
        "staging folder must be gone"
    );
}

/// Pins that several top-level items get a wrapping folder named after the archive, and that a rerun renames instead of overwriting.
#[test]
fn several_top_level_items_get_a_folder_named_after_the_archive() {
    let root = workspace("mehrere");
    fs::write(root.join("quelle/a.txt"), "a").unwrap();
    fs::write(root.join("quelle/b.txt"), "b").unwrap();
    tool(
        "/usr/bin/bsdtar",
        &root.join("quelle"),
        &["-czf", "daten.tar.gz", "a.txt", "b.txt"],
    );

    let first = done_path(run_job(
        root.join("quelle/daten.tar.gz"),
        root.join("ziel"),
        quiet_settings(),
        no_prompt,
    ));
    assert_eq!(first, root.join("ziel/daten"));
    assert_eq!(fs::read_to_string(first.join("b.txt")).unwrap(), "b");

    // Second run: do not overwrite, pick a new name instead.
    let second = done_path(run_job(
        root.join("quelle/daten.tar.gz"),
        root.join("ziel"),
        quiet_settings(),
        no_prompt,
    ));
    assert_eq!(second, root.join("ziel/daten-1"));
}

/// Pins that `FolderMode::Never` extracts directly and renames on a clash with an existing file.
#[test]
fn never_mode_extracts_directly_and_renames_conflicts() {
    let root = workspace("nie");
    fs::write(root.join("quelle/a.txt"), "neu").unwrap();
    tool("/usr/bin/zip", &root.join("quelle"), &["-q", "x.zip", "a.txt"]);
    fs::write(root.join("ziel/a.txt"), "alt").unwrap();

    let settings = Settings {
        folder_mode: FolderMode::Never,
        ..quiet_settings()
    };
    let path = done_path(run_job(
        root.join("quelle/x.zip"),
        root.join("ziel"),
        settings,
        no_prompt,
    ));
    assert_eq!(path, root.join("ziel/a-1.txt"));
    assert_eq!(fs::read_to_string(root.join("ziel/a.txt")).unwrap(), "alt");
    assert_eq!(fs::read_to_string(path).unwrap(), "neu");
}

/// Pins that 7z archives and single gzip files unpack.
#[test]
fn seven_zip_and_gzip_files_unpack() {
    let root = workspace("formate");
    fs::write(root.join("quelle/notiz.txt"), "sieben").unwrap();
    tool(
        "/usr/bin/bsdtar",
        &root.join("quelle"),
        &["--format", "7zip", "-cf", "alt.7z", "notiz.txt"],
    );
    tool("/usr/bin/gzip", &root.join("quelle"), &["-k", "notiz.txt"]);

    let from_7z = done_path(run_job(
        root.join("quelle/alt.7z"),
        root.join("ziel"),
        quiet_settings(),
        no_prompt,
    ));
    assert_eq!(fs::read_to_string(from_7z).unwrap(), "sieben");
    let from_gz = done_path(run_job(
        root.join("quelle/notiz.txt.gz"),
        root.join("ziel"),
        quiet_settings(),
        no_prompt,
    ));
    assert_eq!(from_gz, root.join("ziel/notiz-1.txt"));
    assert_eq!(fs::read_to_string(from_gz).unwrap(), "sieben");
}

/// Pins that a wrong password triggers a second prompt flagged as wrong.
#[test]
fn password_is_asked_again_after_a_wrong_one() {
    // Classic zip encryption verifies a password with a single check byte, so a wrong password passes that
    // check once in 256 archives and only fails later at the CRC. The salt is random per archive; a fresh
    // archive makes three unlucky draws in a row practically impossible.
    for attempt in 0..3 {
        if let Some(asked) = wrong_then_right_password(attempt) {
            assert_eq!(asked, [false, true]);
            return;
        }
    }
    panic!("the wrong password passed the zip check byte three times in a row");
}

/// Extracts a fresh password-protected zip, answering first wrong, then right. Returns the `wrong` flags of
/// the prompts, or `None` if the wrong password slipped through the zip check byte (see the caller).
fn wrong_then_right_password(attempt: u32) -> Option<Vec<bool>> {
    let root = workspace(&format!("passwort-{attempt}"));
    fs::write(root.join("quelle/geheim.txt"), "inhalt").unwrap();
    tool(
        "/usr/bin/zip",
        &root.join("quelle"),
        &["-q", "-P", "richtig", "tresor.zip", "geheim.txt"],
    );

    let mut asked = Vec::new();
    let mut slipped = false;
    let state = run_job(
        root.join("quelle/tresor.zip"),
        root.join("ziel"),
        quiet_settings(),
        |prompt| {
            let Prompt::Password { wrong } = prompt else {
                slipped = true;
                return Answer::Stop;
            };
            asked.push(*wrong);
            let text = if *wrong { "richtig" } else { "falsch" };
            Answer::Password {
                text: text.to_string(),
                apply_to_all: false,
            }
        },
    );
    if slipped {
        return None;
    }
    assert_eq!(fs::read_to_string(done_path(state)).unwrap(), "inhalt");
    Some(asked)
}

/// Pins that answering a password prompt with Stop cancels the job and leaves the destination empty.
#[test]
fn stopping_the_password_prompt_cancels_and_leaves_nothing_behind() {
    let root = workspace("abbruch");
    fs::write(root.join("quelle/geheim.txt"), "inhalt").unwrap();
    tool(
        "/usr/bin/zip",
        &root.join("quelle"),
        &["-q", "-P", "richtig", "tresor.zip", "geheim.txt"],
    );

    let state = run_job(
        root.join("quelle/tresor.zip"),
        root.join("ziel"),
        quiet_settings(),
        |_| Answer::Stop,
    );
    assert!(matches!(state, JobState::Cancelled));
    assert_eq!(fs::read_dir(root.join("ziel")).unwrap().count(), 0);
}

/// Pins that a non-archive file fails and leaves the destination empty.
#[test]
fn a_plain_file_is_not_an_archive() {
    let root = workspace("kein-archiv");
    fs::write(root.join("quelle/brief.txt"), "nur text").unwrap();
    let state = run_job(
        root.join("quelle/brief.txt"),
        root.join("ziel"),
        quiet_settings(),
        no_prompt,
    );
    assert!(matches!(state, JobState::Failed(_)));
    assert_eq!(fs::read_dir(root.join("ziel")).unwrap().count(), 0);
}

/// Pins that `../` entries and writes through outside symlinks cannot leave the destination.
#[test]
fn entries_cannot_escape_the_destination() {
    let root = workspace("ausbruch");
    let source = root.join("quelle");
    fs::write(source.join("boese.txt"), "x").unwrap();
    // Part one: an entry with "../" in its name.
    tool(
        "/usr/bin/bsdtar",
        &source,
        &["-cf", "punkte.tar", "-s", ",^,../../,", "boese.txt"],
    );
    // Part two: a symlink pointing outside, followed by a file "through" that symlink.
    fs::create_dir_all(source.join("eins")).unwrap();
    std::os::unix::fs::symlink(root.join("draussen"), source.join("eins/tuer")).unwrap();
    fs::create_dir_all(source.join("zwei/tuer")).unwrap();
    fs::write(source.join("zwei/tuer/boese.txt"), "x").unwrap();
    fs::create_dir_all(root.join("draussen")).unwrap();
    tool(
        "/usr/bin/bsdtar",
        &source,
        &[
            "-cf",
            "link.tar",
            "-C",
            "eins",
            "tuer",
            "-C",
            "../zwei",
            "tuer/boese.txt",
        ],
    );

    let settings = Settings {
        folder_mode: FolderMode::Always,
        ..quiet_settings()
    };
    let dots = done_path(run_job(
        source.join("punkte.tar"),
        root.join("ziel"),
        settings.clone(),
        no_prompt,
    ));
    assert!(dots.join("boese.txt").is_file());
    assert!(!root.join("boese.txt").exists());

    let state = run_job(source.join("link.tar"), root.join("ziel"), settings, |prompt| {
        assert!(matches!(prompt, Prompt::EntryError { .. }));
        Answer::Continue { apply_to_all: true }
    });
    assert!(matches!(state, JobState::Done { had_errors: true, .. }));
    assert_eq!(
        fs::read_dir(root.join("draussen")).unwrap().count(),
        0,
        "nothing may be written through the symlink"
    );
}

/// Pins that a hardlink cannot reach a file outside the destination through a symlink from the same archive.
#[test]
fn hardlinks_cannot_escape_through_symlinks() {
    use std::os::unix::fs::MetadataExt;
    let root = workspace("hardlink");
    let outside = root.join("draussen");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("geheim.txt"), "secret").unwrap();
    // A symlink `tuer` to the outside folder, then a hardlink entry whose target runs through that symlink.
    let script = format!(
        "import tarfile\n\
         t = tarfile.open('link.tar', 'w')\n\
         s = tarfile.TarInfo('tuer'); s.type = tarfile.SYMTYPE; s.linkname = '{}'; t.addfile(s)\n\
         h = tarfile.TarInfo('kopie.txt'); h.type = tarfile.LNKTYPE; h.linkname = 'tuer/geheim.txt'; t.addfile(h)\n\
         t.close()\n",
        outside.display()
    );
    tool("/usr/bin/python3", &root.join("quelle"), &["-I", "-c", &script]);

    let settings = Settings {
        folder_mode: FolderMode::Always,
        ..quiet_settings()
    };
    let _ = run_job(root.join("quelle/link.tar"), root.join("ziel"), settings, |_| {
        Answer::Continue { apply_to_all: true }
    });
    assert_eq!(
        fs::metadata(outside.join("geheim.txt")).unwrap().nlink(),
        1,
        "no hardlink may point outside"
    );
}

/// Pins that a hardlink to a file earlier in the same archive still works after the escape check.
#[test]
fn hardlinks_inside_the_archive_still_work() {
    let root = workspace("hardlink-ok");
    let script = "import tarfile, io\n\
         t = tarfile.open('ok.tar', 'w')\n\
         d = tarfile.TarInfo('ordner'); d.type = tarfile.DIRTYPE; t.addfile(d)\n\
         f = tarfile.TarInfo('ordner/a.txt'); f.size = 5; t.addfile(f, io.BytesIO(b'hallo'))\n\
         h = tarfile.TarInfo('ordner/b.txt'); h.type = tarfile.LNKTYPE; h.linkname = 'ordner/a.txt'; t.addfile(h)\n\
         t.close()\n";
    tool("/usr/bin/python3", &root.join("quelle"), &["-I", "-c", script]);

    let settings = Settings {
        folder_mode: FolderMode::Always,
        ..quiet_settings()
    };
    let path = done_path(run_job(
        root.join("quelle/ok.tar"),
        root.join("ziel"),
        settings,
        no_prompt,
    ));
    let folder = if path.join("ordner").is_dir() {
        path.join("ordner")
    } else {
        path
    };
    assert_eq!(fs::read_to_string(folder.join("b.txt")).unwrap(), "hallo");
}

/// Pins that numbered split files (`.001`, `.002`) are joined in order.
#[test]
fn split_files_are_joined_in_order() {
    let root = workspace("geteilt");
    fs::write(root.join("quelle/film.mp4.001"), "erster ").unwrap();
    fs::write(root.join("quelle/film.mp4.002"), "zweiter").unwrap();
    let path = done_path(run_job(
        root.join("quelle/film.mp4.001"),
        root.join("ziel"),
        quiet_settings(),
        no_prompt,
    ));
    assert_eq!(path, root.join("ziel/film.mp4"));
    assert_eq!(fs::read_to_string(path).unwrap(), "erster zweiter");
}

/// Pins that file names of uncertain encoding trigger an encoding prompt.
#[test]
fn unsure_file_names_ask_for_the_encoding() {
    let root = workspace("zeichensatz");
    // Hand-built tar header: a file name of Shift-JIS bytes that are not valid UTF-8.
    let mut header = [0u8; 512];
    header[..8].copy_from_slice(&[0x93, 0xFA, 0x96, 0x7B, b'.', b't', b'x', b't']);
    header[100..108].copy_from_slice(b"0000644\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    header[124..136].copy_from_slice(b"00000000002\0");
    header[136..148].copy_from_slice(b"00000000000\0");
    header[148..156].copy_from_slice(b"        ");
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    let checksum: u32 = header.iter().map(|byte| *byte as u32).sum();
    header[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());
    let mut archive = header.to_vec();
    archive.extend_from_slice(b"ok");
    archive.resize(512 * 4, 0);
    fs::write(root.join("quelle/japan.tar"), archive).unwrap();

    const SHIFT_JIS: u32 = 0x0A01;
    let mut asked = 0;
    let state = run_job(
        root.join("quelle/japan.tar"),
        root.join("ziel"),
        quiet_settings(),
        |prompt| {
            assert!(matches!(prompt, Prompt::Encoding { .. }));
            asked += 1;
            Answer::Encoding(SHIFT_JIS)
        },
    );
    assert_eq!(done_path(state), root.join("ziel/日本.txt"));
    assert_eq!(asked, 1);
}

/// Pins that a zip split into `.001` to `.003` parts extracts byte for byte.
#[test]
fn split_archives_unpack_across_their_parts() {
    let root = workspace("geteiltes-archiv");
    let source = root.join("quelle");
    // Poorly compressible content so the archive reliably spans several parts.
    let content: Vec<u8> = (0..200_000u32)
        .map(|index| (index.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    fs::write(source.join("daten.bin"), &content).unwrap();
    tool("/usr/bin/zip", &source, &["-q", "-0", "gross.zip", "daten.bin"]);
    tool(
        "/usr/bin/split",
        &source,
        &["-b", "70000", "-a", "3", "-d", "gross.zip", "gross.zip."],
    );
    fs::rename(source.join("gross.zip.000"), source.join("gross.zip.001x")).unwrap();
    for (from, to) in [("002", "003"), ("001", "002"), ("001x", "001")] {
        fs::rename(
            source.join(format!("gross.zip.{from}")),
            source.join(format!("gross.zip.{to}")),
        )
        .unwrap();
    }
    fs::remove_file(source.join("gross.zip")).unwrap();

    let path = done_path(run_job(
        source.join("gross.zip.001"),
        root.join("ziel"),
        quiet_settings(),
        no_prompt,
    ));
    assert_eq!(path, root.join("ziel/daten.bin"));
    assert!(fs::read(path).unwrap() == content, "content must match byte for byte");
}

/// Benchmark of extraction speed, not part of the normal tests.
/// Run with: `cargo test --release bench_extraction -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_extraction() {
    let root = workspace("bench");
    let data = root.join("quelle/daten");
    fs::create_dir_all(&data).unwrap();
    // Many small files measure the per-entry cost, the large file measures throughput.
    for index in 0..3000 {
        fs::write(
            data.join(format!("klein-{index}.txt")),
            format!("Zeile {index}\n").repeat(200),
        )
        .unwrap();
    }
    let mut big = Vec::with_capacity(256 << 20);
    let mut state = 0x2545_f491_4f6c_dd1du64;
    while big.len() < 256 << 20 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        // Half random, half repeating, so compression has real work to do.
        big.extend_from_slice(&state.to_le_bytes());
        big.extend_from_slice(b"entpacken");
    }
    fs::write(data.join("gross.bin"), &big).unwrap();
    tool("/usr/bin/zip", &root.join("quelle"), &["-qr1", "bench.zip", "daten"]);
    tool("/usr/bin/tar", &root.join("quelle"), &["-czf", "bench.tar.gz", "daten"]);
    tool(
        "/usr/bin/tar",
        &root.join("quelle"),
        &["--format", "7zip", "-cf", "bench.7z", "daten"],
    );
    for name in ["bench.zip", "bench.tar.gz", "bench.7z"] {
        let target = root.join(format!("ziel-{name}"));
        fs::create_dir_all(&target).unwrap();
        let started = Instant::now();
        done_path(run_job_with_timeout(
            root.join("quelle").join(name),
            target,
            quiet_settings(),
            no_prompt,
            Duration::from_secs(300),
        ));
        println!("BENCH {name}: {:.2} s", started.elapsed().as_secs_f64());
    }
    let _ = fs::remove_dir_all(&root);
}

/// A 512-byte ustar header with checksum. `kind` is the type flag byte (e.g. `b'0'` for a regular file).
fn tar_header(name: &str, size: usize, kind: u8) -> Vec<u8> {
    let mut header = vec![0u8; 512];
    header[..name.len()].copy_from_slice(name.as_bytes());
    header[100..108].copy_from_slice(b"0000644\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    header[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
    header[136..148].copy_from_slice(b"00000000000\0");
    header[156] = kind;
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    header[148..156].copy_from_slice(b"        ");
    let sum: u32 = header.iter().map(|&byte| byte as u32).sum();
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    header
}

/// Zero-pads the data to a multiple of the 512-byte tar block size.
fn pad_to_block(data: &mut Vec<u8>) {
    data.resize(data.len().div_ceil(512) * 512, 0);
}

/// A pax record "<length> key=value\n"; the length counts itself.
fn pax_record(key: &str, value: &str) -> String {
    let body = format!(" {key}={value}\n");
    let mut length = body.len() + 1;
    while format!("{length}{body}").len() != length {
        length += 1;
    }
    format!("{length}{body}")
}

/// A hand-built GNU sparse 1.0 tar with one file `name`: data `regions` of (offset, length) filled with 7,
/// and holes everywhere else up to `length`. macOS tar does not create real holes on APFS, hence by hand.
fn gnu_sparse_tar(name: &str, regions: &[(usize, usize)], length: usize) -> Vec<u8> {
    let records: String = [
        ("GNU.sparse.major", "1".to_string()),
        ("GNU.sparse.minor", "0".to_string()),
        ("GNU.sparse.name", name.to_string()),
        ("GNU.sparse.realsize", length.to_string()),
    ]
    .iter()
    .map(|(key, value)| pax_record(key, value))
    .collect();
    let mut archive = tar_header(&format!("PaxHeaders/{name}"), records.len(), b'x');
    let mut pax = records.into_bytes();
    pad_to_block(&mut pax);
    archive.extend(pax);
    let mut map = format!("{}\n", regions.len());
    for (offset, size) in regions {
        map.push_str(&format!("{offset}\n{size}\n"));
    }
    let mut body = map.into_bytes();
    pad_to_block(&mut body);
    for (_, size) in regions {
        body.extend(std::iter::repeat_n(7u8, *size));
    }
    archive.extend(tar_header(&format!("GNUSparseFile.0/{name}"), body.len(), b'0'));
    pad_to_block(&mut body);
    archive.extend(body);
    archive.extend(vec![0u8; 1024]);
    archive
}

/// Pins that GNU sparse files keep their holes and full length.
#[test]
fn sparse_files_keep_their_holes_and_length() {
    // Hole, 5000 bytes of data, hole up to 8 MiB.
    const DATA_OFFSET: usize = 3 << 20;
    const LENGTH: usize = 8 << 20;
    let root = workspace("luecken");
    let archive = gnu_sparse_tar("luecke.bin", &[(DATA_OFFSET, 5000)], LENGTH);
    fs::write(root.join("quelle/luecke.tar"), archive).unwrap();

    let path = done_path(run_job(
        root.join("quelle/luecke.tar"),
        root.join("ziel"),
        quiet_settings(),
        no_prompt,
    ));
    let content = fs::read(path).unwrap();
    assert_eq!(content.len(), LENGTH, "trailing hole must be preserved");
    assert!(content[..DATA_OFFSET].iter().all(|&byte| byte == 0));
    assert!(content[DATA_OFFSET..DATA_OFFSET + 5000].iter().all(|&byte| byte == 7));
    assert!(content[DATA_OFFSET + 5000..].iter().all(|&byte| byte == 0));
}

/// Pins the exact safety report for an archive that tries a path escape, links, an executable and a fifo.
#[test]
fn safety_report_counts_what_the_archive_tried() {
    let root = workspace("bericht");
    let outside = root.join("draussen");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("geheim.txt"), "secret").unwrap();
    let script = format!(
        "import tarfile, io\n\
         t = tarfile.open('mix.tar', 'w')\n\
         def add(name, data=b'', mode=0o644, kind=tarfile.REGTYPE, link=''):\n\
        \x20   i = tarfile.TarInfo(name); i.type = kind; i.mode = mode; i.linkname = link; i.size = len(data)\n\
        \x20   t.addfile(i, io.BytesIO(data) if data else None)\n\
         add('../boese.txt', b'evil')\n\
         add('plain.txt', b'hello')\n\
         add('tool.sh', b'#!/bin/sh\\n', 0o755)\n\
         add('door', kind=tarfile.SYMTYPE, link='{}')\n\
         add('inner', kind=tarfile.SYMTYPE, link='plain.txt')\n\
         add('copy.txt', kind=tarfile.LNKTYPE, link='door/geheim.txt')\n\
         add('pipe', kind=tarfile.FIFOTYPE)\n\
         t.close()\n",
        outside.display()
    );
    tool("/usr/bin/python3", &root.join("quelle"), &["-I", "-c", &script]);

    let settings = Settings {
        folder_mode: FolderMode::Always,
        ..quiet_settings()
    };
    let (state, report) = run_job_report(root.join("quelle/mix.tar"), root.join("ziel"), settings, |prompt| {
        assert!(
            matches!(prompt, Prompt::EntryError { .. }),
            "only the refused hardlink may ask"
        );
        Answer::Continue { apply_to_all: true }
    });
    assert!(matches!(state, JobState::Done { had_errors: true, .. }));
    let expected = SafetyReport {
        entries: 7,
        rewritten_paths: 1,
        outside_links: 1,
        refused_links: 1,
        executables: 1,
        special_skipped: 1,
        written_bytes: 4 + 5 + 10,
    };
    assert_eq!(report, Some(expected));
    assert_eq!(report.unwrap().findings(), 4);
}

/// Runs a Python `script` in `root/quelle` that builds the test archive.
fn python_archive(root: &Path, script: &str) {
    tool("/usr/bin/python3", &root.join("quelle"), &["-I", "-c", script]);
}

/// Pins that stopping a bomb never deletes a file the user put under a name the job had only picked: the
/// refused hard link `X.txt` was never created, so a later file of that name is not the job's.
#[test]
fn stopping_a_bomb_keeps_a_user_file_under_a_name_the_job_only_picked() {
    let root = workspace("bombe-fremde-datei");
    python_archive(
        &root,
        "import tarfile, io\n\
         t = tarfile.open('mix.tar.gz', 'w:gz')\n\
         h = tarfile.TarInfo('X.txt'); h.type = tarfile.LNKTYPE; h.linkname = '..'; t.addfile(h)\n\
         b = tarfile.TarInfo('gross.bin'); b.size = 8 * 1024 * 1024\n\
         t.addfile(b, io.BytesIO(bytes(8 * 1024 * 1024)))\n\
         t.close()\n",
    );
    let user_file = root.join("ziel/X.txt");
    let request = ExtractRequest {
        archive: root.join("quelle/mix.tar.gz"),
        destination: root.join("ziel"),
        settings: Settings {
            folder_mode: FolderMode::Never,
            ..quiet_settings()
        },
        expansion_limit: low_limit(),
    };
    let (state, _) = run_request(
        request,
        |prompt| match prompt {
            Prompt::EntryError { .. } => {
                // The user (or another program) takes the free name while the prompt is open.
                fs::write(&user_file, "mine").unwrap();
                Answer::Continue { apply_to_all: false }
            }
            _ => Answer::Stop,
        },
        JOB_TIMEOUT,
    );
    assert!(matches!(state, JobState::Cancelled));
    assert_eq!(fs::read_to_string(&user_file).unwrap(), "mine");
    assert!(
        !root.join("ziel/gross.bin").exists(),
        "the job's own partial file is gone"
    );
}

/// Pins that names picked for entries that never reached the disk are not top-level items: the result is the
/// one real file, placed without a wrapper folder, and no temporary folder stays behind.
#[test]
fn refused_entries_do_not_count_as_top_level_items() {
    let root = workspace("phantom");
    python_archive(
        &root,
        "import tarfile, io\n\
         t = tarfile.open('phantom.tar', 'w')\n\
         f = tarfile.TarInfo('echt.txt'); f.size = 5; t.addfile(f, io.BytesIO(b'hallo'))\n\
         h = tarfile.TarInfo('kopie.txt'); h.type = tarfile.LNKTYPE; h.linkname = 'gespenst.txt'; t.addfile(h)\n\
         t.close()\n",
    );
    let state = run_job(
        root.join("quelle/phantom.tar"),
        root.join("ziel"),
        quiet_settings(),
        |_| Answer::Continue { apply_to_all: true },
    );
    let JobState::Done { path, had_errors: true } = state else {
        panic!("job did not finish with a skipped entry");
    };
    assert_eq!(path, root.join("ziel/echt.txt"));
    assert_eq!(fs::read_to_string(&path).unwrap(), "hallo");
    let names: Vec<_> = fs::read_dir(root.join("ziel"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["echt.txt"], "no temporary folder or other leftovers");
}

/// Pins that a link to the work folder itself counts as inside when the folder becomes the result, and as
/// outside when the folder is the user's own destination.
#[test]
fn a_link_to_the_work_folder_is_judged_by_what_the_folder_is() {
    for (mode, expected) in [(FolderMode::Always, 0), (FolderMode::Never, 1)] {
        let root = workspace(&format!("wurzel-{mode:?}"));
        python_archive(
            &root,
            "import tarfile, io\n\
             t = tarfile.open('wurzel.tar', 'w')\n\
             f = tarfile.TarInfo('a.txt'); f.size = 1; t.addfile(f, io.BytesIO(b'a'))\n\
             s = tarfile.TarInfo('hier'); s.type = tarfile.SYMTYPE; s.linkname = '.'; t.addfile(s)\n\
             t.close()\n",
        );
        let settings = Settings {
            folder_mode: mode,
            ..quiet_settings()
        };
        let (state, report) = run_job_report(root.join("quelle/wurzel.tar"), root.join("ziel"), settings, no_prompt);
        done_path(state);
        assert_eq!(report.unwrap().outside_links, expected, "{mode:?}");
    }
}

/// Pins that a harmless archive reports no findings and counts its entries.
#[test]
fn clean_archive_reports_no_findings() {
    let root = workspace("sauber");
    fs::create_dir_all(root.join("quelle/projekt")).unwrap();
    fs::write(root.join("quelle/projekt/a.txt"), "hallo").unwrap();
    fs::write(root.join("quelle/projekt/b.txt"), "welt!").unwrap();
    // `-D` leaves out folder entries, so the entry count is exactly the two files.
    tool("/usr/bin/zip", &root.join("quelle"), &["-qrD", "paket.zip", "projekt"]);

    let (state, report) = run_job_report(
        root.join("quelle/paket.zip"),
        root.join("ziel"),
        quiet_settings(),
        no_prompt,
    );
    done_path(state);
    let report = report.unwrap();
    assert_eq!(report.findings(), 0);
    assert_eq!(report.entries, 2);
    assert_eq!(report.written_bytes, 10);
    assert_eq!(report.summary(), "2 items · nothing flagged");
}

/// Builds `bombe.tar.gz` with one 8 MiB file of zeros (a few KB packed) and returns a request with low limits.
fn bomb_request(root: &Path, settings: Settings) -> ExtractRequest {
    let source = root.join("quelle");
    let script = "open('nullen.bin', 'wb').write(bytes(8 * 1024 * 1024))";
    tool("/usr/bin/python3", &source, &["-I", "-c", script]);
    tool("/usr/bin/bsdtar", &source, &["-czf", "bombe.tar.gz", "nullen.bin"]);
    ExtractRequest {
        archive: source.join("bombe.tar.gz"),
        destination: root.join("ziel"),
        settings,
        expansion_limit: low_limit(),
    }
}

/// Bomb limits low enough for test archives: 1 MiB and 10 times the archive size.
fn low_limit() -> ExpansionLimit {
    ExpansionLimit {
        min_bytes: 1024 * 1024,
        max_ratio: 10,
        ..ExpansionLimit::default()
    }
}

/// Runs `archive` from `root/quelle` into `root/ziel` with low bomb limits; returns the end state, the report
/// and how often the bomb question was asked. `stop` answers it with "Stop"; other prompts continue.
fn run_bomb(
    root: &Path,
    archive: &str,
    settings: Settings,
    limit: ExpansionLimit,
    stop: bool,
) -> (JobState, Option<SafetyReport>, u32) {
    let request = ExtractRequest {
        archive: root.join("quelle").join(archive),
        destination: root.join("ziel"),
        settings,
        expansion_limit: limit,
    };
    let mut asked = 0;
    let (state, report) = run_request(
        request,
        |prompt| match prompt {
            Prompt::LargeExpansion { .. } => {
                asked += 1;
                if stop {
                    Answer::Stop
                } else {
                    Answer::Continue { apply_to_all: false }
                }
            }
            _ => Answer::Continue { apply_to_all: true },
        },
        JOB_TIMEOUT,
    );
    (state, report, asked)
}

/// Pins that an archive bomb asks exactly once, and that "Stop" cancels and leaves nothing behind.
#[test]
fn stopping_an_archive_bomb_cancels_and_leaves_nothing_behind() {
    for mode in [FolderMode::OnlyIfMultiple, FolderMode::Never] {
        let root = workspace(&format!("bombe-stopp-{mode:?}"));
        let settings = Settings {
            folder_mode: mode,
            ..quiet_settings()
        };
        let mut asked = 0;
        let (state, report) = run_request(
            bomb_request(&root, settings),
            |prompt| {
                assert!(matches!(prompt, Prompt::LargeExpansion { .. }));
                asked += 1;
                Answer::Stop
            },
            JOB_TIMEOUT,
        );
        assert!(matches!(state, JobState::Cancelled), "{mode:?}");
        assert!(report.is_none());
        assert_eq!(asked, 1, "{mode:?}");
        // Even without a temp folder the half-written file of the current entry is deleted.
        assert_eq!(fs::read_dir(root.join("ziel")).unwrap().count(), 0, "{mode:?}");
    }
}

/// Pins that "Continue" finishes the bomb and that the question is not repeated for the rest of the job.
#[test]
fn continuing_an_archive_bomb_finishes_after_one_question() {
    let root = workspace("bombe-weiter");
    let mut asked = 0;
    let (state, report) = run_request(
        bomb_request(&root, quiet_settings()),
        |_| {
            asked += 1;
            Answer::Continue { apply_to_all: false }
        },
        JOB_TIMEOUT,
    );
    let path = done_path(state);
    assert_eq!(asked, 1);
    assert_eq!(fs::metadata(path).unwrap().len(), 8 * 1024 * 1024);
    assert_eq!(report.unwrap().written_bytes, 8 * 1024 * 1024);
}

/// Pins that holes count towards the bomb limit: a sparse entry with a few bytes of payload and a huge declared
/// length asks before the holes are made, and "Stop" leaves nothing behind.
#[test]
fn sparse_bomb_is_caught_before_its_holes_are_made() {
    let root = workspace("bombe-luecken");
    let archive = gnu_sparse_tar("leer.bin", &[(0, 100)], 64 << 20);
    fs::write(root.join("quelle/leer.tar"), archive).unwrap();
    let (state, _, asked) = run_bomb(&root, "leer.tar", quiet_settings(), low_limit(), true);
    assert!(matches!(state, JobState::Cancelled));
    assert_eq!(asked, 1);
    assert_eq!(fs::read_dir(root.join("ziel")).unwrap().count(), 0);
}

/// Pins that after "Continue" the question comes back for every further tenfold growth of the output.
#[test]
fn a_growing_bomb_is_asked_again_after_each_tenfold() {
    let root = workspace("bombe-wachsend");
    // Data at 2 MiB (asks), at 30 MiB (over 10x of 2 MiB, asks) and a length of 400 MiB (over 10x of 30 MiB).
    let archive = gnu_sparse_tar("wachsend.bin", &[(2 << 20, 100), (30 << 20, 100)], 400 << 20);
    fs::write(root.join("quelle/wachsend.tar"), archive).unwrap();
    let (state, report, asked) = run_bomb(&root, "wachsend.tar", quiet_settings(), low_limit(), false);
    let path = done_path(state);
    assert_eq!(asked, 3);
    assert_eq!(fs::metadata(path).unwrap().len(), 400 << 20);
    assert_eq!(
        report.unwrap().written_bytes,
        200,
        "written bytes stay the bytes actually written"
    );
}

/// Pins that an archive with more entries than the limit asks once, whatever the answer.
#[test]
fn too_many_entries_ask_once() {
    for stop in [false, true] {
        let root = workspace(&format!("viele-{stop}"));
        for index in 0..4 {
            fs::write(root.join(format!("quelle/{index}.txt")), "x").unwrap();
        }
        tool(
            "/usr/bin/zip",
            &root.join("quelle"),
            &["-q", "viele.zip", "0.txt", "1.txt", "2.txt", "3.txt"],
        );
        let limit = ExpansionLimit {
            max_entries: 2,
            ..ExpansionLimit::default()
        };
        let (state, _, asked) = run_bomb(&root, "viele.zip", quiet_settings(), limit, stop);
        assert_eq!(asked, 1, "stop: {stop}");
        if stop {
            assert!(matches!(state, JobState::Cancelled));
            assert_eq!(fs::read_dir(root.join("ziel")).unwrap().count(), 0);
        } else {
            assert_eq!(fs::read_dir(done_path(state)).unwrap().count(), 4);
        }
    }
}

/// Pins that "Stop" in direct mode removes this job's earlier items and nothing of the user's.
#[test]
fn stopping_a_bomb_in_direct_mode_removes_only_what_the_job_created() {
    let root = workspace("bombe-direkt");
    let source = root.join("quelle");
    fs::write(root.join("ziel/meins.txt"), "mine").unwrap();
    fs::write(source.join("erst.txt"), "klein").unwrap();
    tool(
        "/usr/bin/python3",
        &source,
        &["-I", "-c", "open('nullen.bin', 'wb').write(bytes(8 << 20))"],
    );
    tool(
        "/usr/bin/bsdtar",
        &source,
        &["-czf", "zwei.tar.gz", "erst.txt", "nullen.bin"],
    );
    let settings = Settings {
        folder_mode: FolderMode::Never,
        ..quiet_settings()
    };
    let (state, _, asked) = run_bomb(&root, "zwei.tar.gz", settings, low_limit(), true);
    assert!(matches!(state, JobState::Cancelled));
    assert_eq!(asked, 1);
    let left: Vec<_> = fs::read_dir(root.join("ziel"))
        .unwrap()
        .map(|item| item.unwrap().file_name())
        .collect();
    assert_eq!(left, ["meins.txt"]);
    assert_eq!(fs::read_to_string(root.join("ziel/meins.txt")).unwrap(), "mine");
}

/// Pins that a symlink chain is judged by where it really leads: `a/s -> .` then `a/t -> s/../../x` looks
/// harmless as text but resolves to the destination folder outside the extracted items.
#[test]
fn link_chains_are_judged_where_they_really_lead() {
    let root = workspace("kette");
    fs::write(root.join("ziel/x"), "outside").unwrap();
    let script = "import tarfile\n\
         t = tarfile.open('kette.tar', 'w')\n\
         d = tarfile.TarInfo('a'); d.type = tarfile.DIRTYPE; t.addfile(d)\n\
         s = tarfile.TarInfo('a/s'); s.type = tarfile.SYMTYPE; s.linkname = '.'; t.addfile(s)\n\
         l = tarfile.TarInfo('a/t'); l.type = tarfile.SYMTYPE; l.linkname = 's/../../x'; t.addfile(l)\n\
         t.close()\n";
    tool("/usr/bin/python3", &root.join("quelle"), &["-I", "-c", script]);
    let settings = Settings {
        folder_mode: FolderMode::Always,
        ..quiet_settings()
    };
    let (state, report) = run_job_report(root.join("quelle/kette.tar"), root.join("ziel"), settings, no_prompt);
    done_path(state);
    assert_eq!(report.unwrap().outside_links, 1);
}

/// Pins that in direct mode a link into the user's existing folder counts as outside, even though the
/// archive's own folder of that name was renamed and the link text looks like it stays inside.
#[test]
fn direct_mode_links_into_existing_folders_count_as_outside() {
    let root = workspace("direkt-link");
    fs::create_dir_all(root.join("ziel/docs")).unwrap();
    fs::write(root.join("ziel/docs/geheim.txt"), "secret").unwrap();
    let script = "import tarfile, io\n\
         t = tarfile.open('docs.tar', 'w')\n\
         f = tarfile.TarInfo('docs/a.txt'); f.size = 2; t.addfile(f, io.BytesIO(b'ok'))\n\
         l = tarfile.TarInfo('zeiger'); l.type = tarfile.SYMTYPE; l.linkname = 'docs/geheim.txt'; t.addfile(l)\n\
         t.close()\n";
    tool("/usr/bin/python3", &root.join("quelle"), &["-I", "-c", script]);
    let settings = Settings {
        folder_mode: FolderMode::Never,
        ..quiet_settings()
    };
    let (state, report) = run_job_report(root.join("quelle/docs.tar"), root.join("ziel"), settings, no_prompt);
    assert!(matches!(state, JobState::Done { had_errors: false, .. }));
    assert!(
        root.join("ziel/docs-1/a.txt").is_file(),
        "the archive's folder is renamed"
    );
    assert_eq!(report.unwrap().outside_links, 1);
}

/// Pins that a sanitized hard link target counts as a rewritten path, and that a hard link to a missing
/// source is an ordinary entry error, not a refusal.
#[test]
fn hard_link_targets_are_reported_precisely() {
    let root = workspace("hardlink-bericht");
    let script = "import tarfile, io\n\
         t = tarfile.open('h.tar', 'w')\n\
         f = tarfile.TarInfo('ordner/a.txt'); f.size = 5; t.addfile(f, io.BytesIO(b'hallo'))\n\
         h = tarfile.TarInfo('ordner/b.txt'); h.type = tarfile.LNKTYPE; h.linkname = '../../ordner/a.txt'; t.addfile(h)\n\
         m = tarfile.TarInfo('ordner/c.txt'); m.type = tarfile.LNKTYPE; m.linkname = 'ordner/fehlt.txt'; t.addfile(m)\n\
         t.close()\n";
    tool("/usr/bin/python3", &root.join("quelle"), &["-I", "-c", script]);
    let settings = Settings {
        folder_mode: FolderMode::Always,
        ..quiet_settings()
    };
    let (state, report) = run_job_report(root.join("quelle/h.tar"), root.join("ziel"), settings, |prompt| {
        assert!(matches!(prompt, Prompt::EntryError { .. }));
        Answer::Continue { apply_to_all: true }
    });
    let JobState::Done { path, had_errors: true } = state else {
        panic!("the missing source must be an entry error");
    };
    assert_eq!(fs::read_to_string(path.join("ordner/b.txt")).unwrap(), "hallo");
    let report = report.unwrap();
    assert_eq!(report.rewritten_paths, 1);
    assert_eq!(report.refused_links, 0);
}
