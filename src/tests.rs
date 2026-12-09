//! Prüfungen des ganzen Entpack-Ablaufs mit echten Archiven, die die Werkzeuge von macOS erzeugen.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::extract::ExtractRequest;
use crate::queue::{Answer, JobState, Prompt, Queue};
use crate::settings::{FolderMode, Settings};

const JOB_TIMEOUT: Duration = Duration::from_secs(20);

/// Frischer Arbeitsordner je Test mit den Unterordnern `quelle` und `ziel`.
fn workspace(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("unpackr-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("quelle")).unwrap();
    fs::create_dir_all(root.join("ziel")).unwrap();
    root
}

fn tool(program: &str, directory: &Path, arguments: &[&str]) {
    let status = Command::new(program).current_dir(directory).args(arguments).output().unwrap();
    assert!(status.status.success(), "{program} {arguments:?}: {}", String::from_utf8_lossy(&status.stderr));
}

fn quiet_settings() -> Settings {
    // Im Test soll sich kein Finder-Fenster öffnen.
    Settings { reveal_item: false, ..Settings::default() }
}

/// Lässt einen Auftrag durch die Warteschlange laufen. `answer` beantwortet Rückfragen.
fn run_job(archive: PathBuf, destination: PathBuf, settings: Settings, answer: impl FnMut(&Prompt) -> Answer) -> JobState {
    run_job_with_timeout(archive, destination, settings, answer, JOB_TIMEOUT)
}

fn run_job_with_timeout(
    archive: PathBuf,
    destination: PathBuf,
    settings: Settings,
    mut answer: impl FnMut(&Prompt) -> Answer,
    timeout: Duration,
) -> JobState {
    let mut queue = Queue::new(eframe::egui::Context::default());
    queue.add(ExtractRequest { archive, destination, settings });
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
            return queue.jobs.remove(0).state;
        }
        assert!(started.elapsed() < timeout, "Auftrag hängt");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn no_prompt(_: &Prompt) -> Answer {
    panic!("unerwartete Rückfrage")
}

fn done_path(state: JobState) -> PathBuf {
    match state {
        JobState::Done { path, had_errors: false } => path,
        JobState::Failed(message) => panic!("fehlgeschlagen: {message}"),
        _ => panic!("Auftrag nicht sauber beendet"),
    }
}

#[test]
fn single_top_level_item_gets_no_extra_folder() {
    let root = workspace("solo");
    fs::create_dir_all(root.join("quelle/projekt")).unwrap();
    fs::write(root.join("quelle/projekt/lies.txt"), "hallo").unwrap();
    tool("/usr/bin/zip", &root.join("quelle"), &["-qr", "paket.zip", "projekt"]);

    let path = done_path(run_job(root.join("quelle/paket.zip"), root.join("ziel"), quiet_settings(), no_prompt));
    assert_eq!(path, root.join("ziel/projekt"));
    assert_eq!(fs::read_to_string(path.join("lies.txt")).unwrap(), "hallo");
    assert_eq!(fs::read_dir(root.join("ziel")).unwrap().count(), 1, "Zwischenordner muss weg sein");
}

#[test]
fn several_top_level_items_get_a_folder_named_after_the_archive() {
    let root = workspace("mehrere");
    fs::write(root.join("quelle/a.txt"), "a").unwrap();
    fs::write(root.join("quelle/b.txt"), "b").unwrap();
    tool("/usr/bin/bsdtar", &root.join("quelle"), &["-czf", "daten.tar.gz", "a.txt", "b.txt"]);

    let first = done_path(run_job(root.join("quelle/daten.tar.gz"), root.join("ziel"), quiet_settings(), no_prompt));
    assert_eq!(first, root.join("ziel/daten"));
    assert_eq!(fs::read_to_string(first.join("b.txt")).unwrap(), "b");

    // Zweiter Lauf: nichts überschreiben, sondern ausweichen.
    let second = done_path(run_job(root.join("quelle/daten.tar.gz"), root.join("ziel"), quiet_settings(), no_prompt));
    assert_eq!(second, root.join("ziel/daten-1"));
}

#[test]
fn never_mode_extracts_directly_and_renames_conflicts() {
    let root = workspace("nie");
    fs::write(root.join("quelle/a.txt"), "neu").unwrap();
    tool("/usr/bin/zip", &root.join("quelle"), &["-q", "x.zip", "a.txt"]);
    fs::write(root.join("ziel/a.txt"), "alt").unwrap();

    let settings = Settings { folder_mode: FolderMode::Never, ..quiet_settings() };
    let path = done_path(run_job(root.join("quelle/x.zip"), root.join("ziel"), settings, no_prompt));
    assert_eq!(path, root.join("ziel/a-1.txt"));
    assert_eq!(fs::read_to_string(root.join("ziel/a.txt")).unwrap(), "alt");
    assert_eq!(fs::read_to_string(path).unwrap(), "neu");
}

#[test]
fn seven_zip_and_gzip_files_unpack() {
    let root = workspace("formate");
    fs::write(root.join("quelle/notiz.txt"), "sieben").unwrap();
    tool("/usr/bin/bsdtar", &root.join("quelle"), &["--format", "7zip", "-cf", "alt.7z", "notiz.txt"]);
    tool("/usr/bin/gzip", &root.join("quelle"), &["-k", "notiz.txt"]);

    let from_7z = done_path(run_job(root.join("quelle/alt.7z"), root.join("ziel"), quiet_settings(), no_prompt));
    assert_eq!(fs::read_to_string(from_7z).unwrap(), "sieben");
    let from_gz = done_path(run_job(root.join("quelle/notiz.txt.gz"), root.join("ziel"), quiet_settings(), no_prompt));
    assert_eq!(from_gz, root.join("ziel/notiz-1.txt"));
    assert_eq!(fs::read_to_string(from_gz).unwrap(), "sieben");
}

#[test]
fn password_is_asked_again_after_a_wrong_one() {
    let root = workspace("passwort");
    fs::write(root.join("quelle/geheim.txt"), "inhalt").unwrap();
    tool("/usr/bin/zip", &root.join("quelle"), &["-q", "-P", "richtig", "tresor.zip", "geheim.txt"]);

    let mut asked = Vec::new();
    let state = run_job(root.join("quelle/tresor.zip"), root.join("ziel"), quiet_settings(), |prompt| {
        let Prompt::Password { wrong } = prompt else { panic!("falsche Rückfrage") };
        asked.push(*wrong);
        let text = if *wrong { "richtig" } else { "falsch" };
        Answer::Password { text: text.to_string(), apply_to_all: false }
    });
    assert_eq!(fs::read_to_string(done_path(state)).unwrap(), "inhalt");
    assert_eq!(asked, [false, true]);
}

#[test]
fn stopping_the_password_prompt_cancels_and_leaves_nothing_behind() {
    let root = workspace("abbruch");
    fs::write(root.join("quelle/geheim.txt"), "inhalt").unwrap();
    tool("/usr/bin/zip", &root.join("quelle"), &["-q", "-P", "richtig", "tresor.zip", "geheim.txt"]);

    let state = run_job(root.join("quelle/tresor.zip"), root.join("ziel"), quiet_settings(), |_| Answer::Stop);
    assert!(matches!(state, JobState::Cancelled));
    assert_eq!(fs::read_dir(root.join("ziel")).unwrap().count(), 0);
}

#[test]
fn a_plain_file_is_not_an_archive() {
    let root = workspace("kein-archiv");
    fs::write(root.join("quelle/brief.txt"), "nur text").unwrap();
    let state = run_job(root.join("quelle/brief.txt"), root.join("ziel"), quiet_settings(), no_prompt);
    assert!(matches!(state, JobState::Failed(_)));
    assert_eq!(fs::read_dir(root.join("ziel")).unwrap().count(), 0);
}

#[test]
fn entries_cannot_escape_the_destination() {
    let root = workspace("ausbruch");
    let source = root.join("quelle");
    fs::write(source.join("boese.txt"), "x").unwrap();
    // Erster Teil: ein Eintrag mit "../" im Namen.
    tool("/usr/bin/bsdtar", &source, &["-cf", "punkte.tar", "-s", ",^,../../,", "boese.txt"]);
    // Zweiter Teil: ein Symlink nach draußen und danach eine Datei "durch" diesen Symlink.
    fs::create_dir_all(source.join("eins")).unwrap();
    std::os::unix::fs::symlink(root.join("draussen"), source.join("eins/tuer")).unwrap();
    fs::create_dir_all(source.join("zwei/tuer")).unwrap();
    fs::write(source.join("zwei/tuer/boese.txt"), "x").unwrap();
    fs::create_dir_all(root.join("draussen")).unwrap();
    tool("/usr/bin/bsdtar", &source, &["-cf", "link.tar", "-C", "eins", "tuer", "-C", "../zwei", "tuer/boese.txt"]);

    let settings = Settings { folder_mode: FolderMode::Always, ..quiet_settings() };
    let dots = done_path(run_job(source.join("punkte.tar"), root.join("ziel"), settings.clone(), no_prompt));
    assert!(dots.join("boese.txt").is_file());
    assert!(!root.join("boese.txt").exists());

    let state = run_job(source.join("link.tar"), root.join("ziel"), settings, |prompt| {
        assert!(matches!(prompt, Prompt::EntryError { .. }));
        Answer::Continue { apply_to_all: true }
    });
    assert!(matches!(state, JobState::Done { had_errors: true, .. }));
    assert_eq!(fs::read_dir(root.join("draussen")).unwrap().count(), 0, "nichts darf durch den Symlink geschrieben werden");
}

#[test]
fn split_files_are_joined_in_order() {
    let root = workspace("geteilt");
    fs::write(root.join("quelle/film.mp4.001"), "erster ").unwrap();
    fs::write(root.join("quelle/film.mp4.002"), "zweiter").unwrap();
    let path = done_path(run_job(root.join("quelle/film.mp4.001"), root.join("ziel"), quiet_settings(), no_prompt));
    assert_eq!(path, root.join("ziel/film.mp4"));
    assert_eq!(fs::read_to_string(path).unwrap(), "erster zweiter");
}

#[test]
fn unsure_file_names_ask_for_the_encoding() {
    let root = workspace("zeichensatz");
    // Tar-Kopf von Hand: ein Dateiname aus Shift-JIS-Bytes, die kein gültiges UTF-8 sind.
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
    let state = run_job(root.join("quelle/japan.tar"), root.join("ziel"), quiet_settings(), |prompt| {
        assert!(matches!(prompt, Prompt::Encoding { .. }));
        asked += 1;
        Answer::Encoding(SHIFT_JIS)
    });
    assert_eq!(done_path(state), root.join("ziel/日本.txt"));
    assert_eq!(asked, 1);
}

#[test]
fn split_archives_unpack_across_their_parts() {
    let root = workspace("geteiltes-archiv");
    let source = root.join("quelle");
    // Schlecht komprimierbarer Inhalt, damit das Archiv sicher über mehrere Teile reicht.
    let content: Vec<u8> = (0..200_000u32).map(|index| (index.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    fs::write(source.join("daten.bin"), &content).unwrap();
    tool("/usr/bin/zip", &source, &["-q", "-0", "gross.zip", "daten.bin"]);
    tool("/usr/bin/split", &source, &["-b", "70000", "-a", "3", "-d", "gross.zip", "gross.zip."]);
    fs::rename(source.join("gross.zip.000"), source.join("gross.zip.001x")).unwrap();
    for (from, to) in [("002", "003"), ("001", "002"), ("001x", "001")] {
        fs::rename(source.join(format!("gross.zip.{from}")), source.join(format!("gross.zip.{to}"))).unwrap();
    }
    fs::remove_file(source.join("gross.zip")).unwrap();

    let path = done_path(run_job(source.join("gross.zip.001"), root.join("ziel"), quiet_settings(), no_prompt));
    assert_eq!(path, root.join("ziel/daten.bin"));
    assert!(fs::read(path).unwrap() == content, "Inhalt muss Byte für Byte stimmen");
}

/// Messlauf für das Entpack-Tempo, nicht Teil der normalen Tests.
/// Aufruf: `cargo test --release bench_extraction -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_extraction() {
    let root = workspace("bench");
    let data = root.join("quelle/daten");
    fs::create_dir_all(&data).unwrap();
    // Viele kleine Dateien prüfen den Aufwand je Eintrag, die große Datei den Durchsatz.
    for index in 0..3000 {
        fs::write(data.join(format!("klein-{index}.txt")), format!("Zeile {index}\n").repeat(200)).unwrap();
    }
    let mut big = Vec::with_capacity(256 << 20);
    let mut state = 0x2545_f491_4f6c_dd1du64;
    while big.len() < 256 << 20 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        // Halb zufällig, halb wiederholend, damit die Kompression echte Arbeit hat.
        big.extend_from_slice(&state.to_le_bytes());
        big.extend_from_slice(b"entpacken");
    }
    fs::write(data.join("gross.bin"), &big).unwrap();
    tool("/usr/bin/zip", &root.join("quelle"), &["-qr1", "bench.zip", "daten"]);
    tool("/usr/bin/tar", &root.join("quelle"), &["-czf", "bench.tar.gz", "daten"]);
    tool("/usr/bin/tar", &root.join("quelle"), &["--format", "7zip", "-cf", "bench.7z", "daten"]);
    for name in ["bench.zip", "bench.tar.gz", "bench.7z"] {
        let target = root.join(format!("ziel-{name}"));
        fs::create_dir_all(&target).unwrap();
        let started = Instant::now();
        done_path(run_job_with_timeout(root.join("quelle").join(name), target, quiet_settings(), no_prompt, Duration::from_secs(300)));
        println!("BENCH {name}: {:.2} s", started.elapsed().as_secs_f64());
    }
    let _ = fs::remove_dir_all(&root);
}

/// Ein 512-Byte-Kopf im ustar-Format, mit Prüfsumme.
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

fn pad_to_block(data: &mut Vec<u8>) {
    data.resize(data.len().div_ceil(512) * 512, 0);
}

/// Ein pax-Eintrag "<länge> schlüssel=wert\n", die Länge zählt sich selbst mit.
fn pax_record(key: &str, value: &str) -> String {
    let body = format!(" {key}={value}\n");
    let mut length = body.len() + 1;
    while format!("{length}{body}").len() != length {
        length += 1;
    }
    format!("{length}{body}")
}

#[test]
fn sparse_files_keep_their_holes_and_length() {
    // Von Hand gebautes GNU-sparse-1.0-Archiv: Lücke, 5000 Bytes Daten, Lücke bis 8 MiB.
    // macOS-tar legt auf APFS keine echten Lücken an, daher der Eigenbau.
    const DATA_OFFSET: usize = 3 << 20;
    const LENGTH: usize = 8 << 20;
    let root = workspace("luecken");
    let records: String = [
        ("GNU.sparse.major", "1".to_string()),
        ("GNU.sparse.minor", "0".to_string()),
        ("GNU.sparse.name", "luecke.bin".to_string()),
        ("GNU.sparse.realsize", LENGTH.to_string()),
    ]
    .iter()
    .map(|(key, value)| pax_record(key, value))
    .collect();
    let mut archive = tar_header("PaxHeaders/luecke.bin", records.len(), b'x');
    let mut pax = records.into_bytes();
    pad_to_block(&mut pax);
    archive.extend(pax);
    let mut body = format!("1\n{DATA_OFFSET}\n5000\n").into_bytes();
    pad_to_block(&mut body);
    body.extend(std::iter::repeat_n(7u8, 5000));
    archive.extend(tar_header("GNUSparseFile.0/luecke.bin", body.len(), b'0'));
    pad_to_block(&mut body);
    archive.extend(body);
    archive.extend(vec![0u8; 1024]);
    fs::write(root.join("quelle/luecke.tar"), archive).unwrap();

    let path = done_path(run_job(root.join("quelle/luecke.tar"), root.join("ziel"), quiet_settings(), no_prompt));
    let content = fs::read(path).unwrap();
    assert_eq!(content.len(), LENGTH, "Lücke am Ende muss erhalten bleiben");
    assert!(content[..DATA_OFFSET].iter().all(|&byte| byte == 0));
    assert!(content[DATA_OFFSET..DATA_OFFSET + 5000].iter().all(|&byte| byte == 7));
    assert!(content[DATA_OFFSET + 5000..].iter().all(|&byte| byte == 0));
}
