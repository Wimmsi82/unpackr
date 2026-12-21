//! Flow of an extraction job:
//! check the destination, extract, place the result, set the date, then Trash and Finder.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::formats;
use crate::placement;
use crate::platform;
use crate::queue::{Answer, JobLink, Prompt};
use crate::safety::{ExpansionLimit, SafetyReport};
use crate::settings::{FolderDate, FolderMode, Settings};
use crate::unpacker::{Summary, Unpacker};

/// A job: which archive, where to, with which settings.
pub struct ExtractRequest {
    pub archive: PathBuf,
    pub destination: PathBuf,
    pub settings: Settings,
    /// When the output counts as an archive bomb. Not a user setting; tests lower it.
    pub expansion_limit: ExpansionLimit,
}

/// Result of a successful job.
#[derive(Debug)]
pub struct Outcome {
    /// Where the extracted content ended up.
    pub path: PathBuf,
    /// True if some entries were skipped after errors.
    pub had_errors: bool,
    /// What the archive tried to do.
    pub report: SafetyReport,
}

/// Why a job has no result.
#[derive(Debug)]
pub enum ExtractError {
    /// The user cancelled, or declined a prompt that was required to continue.
    Cancelled,
    /// A failure with a message that is ready to show to the user.
    Failed(String),
}

/// Wraps an I/O error with context into a user-facing `ExtractError::Failed`.
fn failed(context: &str, error: &std::io::Error) -> ExtractError {
    ExtractError::Failed(format!("{context}: {error}"))
}

/// Extracts an archive completely. Returns the path of the result, or the reason it failed.
pub fn run(request: &ExtractRequest, link: &JobLink) -> Result<Outcome, ExtractError> {
    if link.cancelled() {
        return Err(ExtractError::Cancelled);
    }
    let destination = writable_destination(&request.destination, link)?;
    let volumes = formats::volume_paths(&request.archive);
    let settings = &request.settings;
    let use_temp = settings.folder_mode != FolderMode::Never;
    let work_dir = if use_temp {
        placement::create_temp_dir(&destination).map_err(|error| failed("Could not create folder", &error))?
    } else {
        destination.clone()
    };

    let unpacked = Unpacker::new(&work_dir, settings, &volumes, !use_temp)
        .with_limit(request.expansion_limit)
        .unpack(link);
    let summary = match unpacked {
        Ok(summary) if !summary.top_level.is_empty() => summary,
        other => {
            if use_temp {
                // Do not leave half-extracted files behind in the temporary folder.
                let _ = fs::remove_dir_all(&work_dir);
            }
            return Err(other
                .err()
                .unwrap_or(ExtractError::Failed("The archive contains no files.".to_string())));
        }
    };

    let path = if use_temp {
        place_result(&destination, &work_dir, &summary, settings, &volumes[0])
            .map_err(|error| failed("Could not place the result", &error))?
    } else {
        direct_result(&destination, &summary)
    };
    after_success(settings, &volumes, &path, summary.had_errors);
    Ok(Outcome {
        path,
        had_errors: summary.had_errors,
        report: summary.report,
    })
}

/// Asks for another folder as long as the destination is not writable. Returns the usable folder.
fn writable_destination(requested: &Path, link: &JobLink) -> Result<PathBuf, ExtractError> {
    let mut destination = requested.to_path_buf();
    loop {
        // A freshly chosen folder may not exist yet. If creating it fails, the writability check below catches it.
        let _ = fs::create_dir_all(&destination);
        if platform::is_writable(&destination) {
            return Ok(destination);
        }
        match link.ask(Prompt::NotWritable) {
            Answer::Destination(chosen) => {
                link.destination_changed(&chosen);
                destination = chosen;
            }
            _ => return Err(ExtractError::Cancelled),
        }
    }
}

/// Moves the result from the temporary folder to its final place and sets the date. Returns the final path.
fn place_result(
    destination: &Path,
    temp_dir: &Path,
    summary: &Summary,
    settings: &Settings,
    archive: &Path,
) -> std::io::Result<PathBuf> {
    let copy_date = settings.folder_date == FolderDate::Archive;
    let archive_time = fs::metadata(archive).and_then(|metadata| metadata.modified()).ok();
    let solo_item = settings.folder_mode == FolderMode::OnlyIfMultiple && summary.top_level.len() == 1;

    if solo_item {
        let name = &summary.top_level[0];
        // `unique_path` picks a free name so an existing item in the destination is never replaced.
        let target = placement::unique_path(&destination.join(name));
        rename_patiently(&temp_dir.join(name), &target)?;
        fs::remove_dir_all(temp_dir)?;
        if settings.change_date_of_items {
            let time = if copy_date {
                archive_time
            } else {
                Some(SystemTime::now())
            };
            set_date(&target, time);
        }
        return Ok(target);
    }

    let target = placement::unique_path(&destination.join(formats::archive_base_name(archive)));
    rename_patiently(temp_dir, &target)?;
    // The result folder gets normal, fixed rights regardless of how the temporary folder was created.
    platform::set_folder_mode(&target, 0o755)?;
    if copy_date {
        set_date(&target, archive_time);
    }
    Ok(target)
}

/// Renames through `platform::rename_no_replace`, which refuses an existing target on Windows only. There a
/// virus scanner or the indexer may hold the freshly written entry for a moment, so a refused rename is
/// retried a few times.
fn rename_patiently(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    const ATTEMPTS: u32 = 5;
    #[cfg(not(windows))]
    const ATTEMPTS: u32 = 1;
    let mut attempt = 1;
    loop {
        match platform::rename_no_replace(from, to) {
            Err(error) if attempt < ATTEMPTS && is_transient_lock(&error) => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            result => return result,
        }
    }
}

/// Whether a rename failed because another process briefly holds the entry: access denied, or the Windows
/// sharing violation (code 32), which std does not map to `PermissionDenied`.
fn is_transient_lock(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::PermissionDenied || error.raw_os_error() == Some(32)
}

/// Sets the modification date; a failure is only logged because the extracted content is still fine.
fn set_date(path: &Path, time: Option<SystemTime>) {
    let Some(time) = time else {
        return;
    };
    if let Err(error) = placement::set_modified(path, time) {
        eprintln!("Could not set the date of {}: {error}", path.display());
    }
}

/// Result without a temporary folder: the single top-level item itself, otherwise the destination folder.
fn direct_result(destination: &Path, summary: &Summary) -> PathBuf {
    match summary.top_level.as_slice() {
        [single] => destination.join(single),
        _ => destination.to_path_buf(),
    }
}

/// Trash and Finder after extraction. The Trash step only runs without errors so that no archive with
/// incompletely extracted content is lost.
fn after_success(settings: &Settings, volumes: &[PathBuf], result: &Path, had_errors: bool) {
    if settings.trash_archive && !had_errors {
        for volume in volumes {
            if let Err(error) = platform::move_to_trash(volume) {
                eprintln!("Could not move {} to the Trash: {error}", volume.display());
            }
        }
    }
    if settings.reveal_item {
        platform::reveal(result);
    }
}
