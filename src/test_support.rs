//! Helpers shared by the end-to-end tests of every platform: a fresh work folder, a runner for external
//! tools and a way to push one extraction request through the queue.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::extract::ExtractRequest;
use crate::queue::{Answer, JobState, Prompt, Queue};
use crate::safety::{ExpansionLimit, SafetyReport};
use crate::settings::Settings;

/// How long a test job may run before the test fails as hanging.
pub(crate) const JOB_TIMEOUT: Duration = Duration::from_secs(20);

/// Fresh working folder per test with the subfolders `quelle` (source) and `ziel` (destination).
pub(crate) fn workspace(name: &str) -> PathBuf {
    // `main` sets the UTF-8 locale, but tests never run it. Without it libarchive on Windows returns
    // names in the "C" locale and Unicode names would not survive.
    #[cfg(windows)]
    {
        static LOCALE: std::sync::Once = std::sync::Once::new();
        LOCALE.call_once(crate::platform::use_utf8_locale);
    }
    let root = std::env::temp_dir().join(format!("unpackr-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("quelle")).unwrap();
    fs::create_dir_all(root.join("ziel")).unwrap();
    root
}

/// Runs a command line tool in `directory` and fails the test if it exits non-zero.
pub(crate) fn tool(program: &str, directory: &Path, arguments: &[&str]) {
    let status = Command::new(program)
        .current_dir(directory)
        .args(arguments)
        .output()
        .unwrap_or_else(|error| panic!("{program}: {error}"));
    assert!(
        status.status.success(),
        "{program} {arguments:?}: {}",
        String::from_utf8_lossy(&status.stderr)
    );
}

/// Creates a junction `link` that leads to the existing folder `target`. Junctions need no special rights.
#[cfg(windows)]
pub(crate) fn make_junction(link: &Path, target: &Path) {
    // cmd reads `/` as a switch character, and `Path::join` keeps the `/` of its argument. Rebuilding the
    // paths from their components leaves only backslashes.
    let (link, target): (PathBuf, PathBuf) = (link.components().collect(), target.components().collect());
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "mklink: {}",
        String::from_utf8_lossy(&made.stderr)
    );
}

/// Default settings without revealing the result, so tests do not open Finder windows.
pub(crate) fn quiet_settings() -> Settings {
    // Tests must not open Finder windows.
    Settings {
        reveal_item: false,
        ..Settings::default()
    }
}

/// Runs one job through the queue and returns its final state. `answer` responds to prompts.
pub(crate) fn run_job(
    archive: PathBuf,
    destination: PathBuf,
    settings: Settings,
    answer: impl FnMut(&Prompt) -> Answer,
) -> JobState {
    run_job_with_timeout(archive, destination, settings, answer, JOB_TIMEOUT)
}

/// Like [`run_job`] with a custom timeout. Panics if the job is still active when it expires.
pub(crate) fn run_job_with_timeout(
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
pub(crate) fn run_job_report(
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
pub(crate) fn run_request(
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
pub(crate) fn no_prompt(_: &Prompt) -> Answer {
    panic!("unexpected prompt")
}

/// Returns the result path of a cleanly finished job, panics on any other state.
pub(crate) fn done_path(state: JobState) -> PathBuf {
    match state {
        JobState::Done {
            path,
            had_errors: false,
        } => path,
        JobState::Failed(message) => panic!("failed: {message}"),
        _ => panic!("job did not finish cleanly"),
    }
}

/// A 512-byte ustar header with checksum. `kind` is the type flag byte (e.g. `b'0'` for a regular file).
pub(crate) fn tar_header(name: &str, size: usize, kind: u8) -> Vec<u8> {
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
pub(crate) fn pad_to_block(data: &mut Vec<u8>) {
    data.resize(data.len().div_ceil(512) * 512, 0);
}
