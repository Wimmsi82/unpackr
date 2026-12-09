//! Ablauf eines Entpack-Auftrags:
//! Zielordner prüfen, entpacken, Ergebnis ablegen, Datum setzen, Papierkorb und Finder.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::formats;
use crate::placement;
use crate::queue::{Answer, JobLink, Prompt};
use crate::settings::{FolderDate, FolderMode, Settings};
use crate::unpacker::{Summary, Unpacker};

/// Ein Auftrag: welches Archiv, wohin, mit welchen Einstellungen.
pub struct ExtractRequest {
    pub archive: PathBuf,
    pub destination: PathBuf,
    pub settings: Settings,
}

/// Ergebnis eines erfolgreichen Auftrags.
#[derive(Debug)]
pub struct Outcome {
    pub path: PathBuf,
    pub had_errors: bool,
}

/// Warum ein Auftrag kein Ergebnis hat.
#[derive(Debug)]
pub enum ExtractError {
    Cancelled,
    Failed(String),
}

fn failed(context: &str, error: std::io::Error) -> ExtractError {
    ExtractError::Failed(format!("{context}: {error}"))
}

/// Entpackt ein Archiv vollständig. Liefert den Pfad des Ergebnisses oder den Grund des Scheiterns.
pub fn run(request: &ExtractRequest, link: &JobLink) -> Result<Outcome, ExtractError> {
    if link.cancelled() {
        return Err(ExtractError::Cancelled);
    }
    let destination = writable_destination(&request.destination, link)?;
    let volumes = formats::volume_paths(&request.archive);
    let settings = &request.settings;
    let use_temp = settings.folder_mode != FolderMode::Never;
    let work_dir = if use_temp {
        placement::create_temp_dir(&destination).map_err(|error| failed("Could not create folder", error))?
    } else {
        destination.clone()
    };

    let unpacked = Unpacker::new(&work_dir, settings, &volumes, !use_temp).unpack(link);
    let summary = match unpacked {
        Ok(summary) if !summary.top_level.is_empty() => summary,
        other => {
            if use_temp {
                // Halb Entpacktes im Zwischenordner soll nicht liegen bleiben.
                let _ = fs::remove_dir_all(&work_dir);
            }
            return Err(other.err().unwrap_or(ExtractError::Failed("The archive contains no files.".to_string())));
        }
    };

    let path = if use_temp {
        place_result(&destination, &work_dir, &summary, settings, &volumes[0])
            .map_err(|error| failed("Could not place the result", error))?
    } else {
        direct_result(&destination, &summary)
    };
    after_success(settings, &volumes, &path, summary.had_errors);
    Ok(Outcome { path, had_errors: summary.had_errors })
}

/// Fragt nach einem anderen Ordner, solange der Zielordner nicht beschreibbar ist.
fn writable_destination(requested: &Path, link: &JobLink) -> Result<PathBuf, ExtractError> {
    let mut destination = requested.to_path_buf();
    loop {
        // Ein frisch gewählter Ordner kann noch fehlen. Scheitert das Anlegen, greift die Prüfung darunter.
        let _ = fs::create_dir_all(&destination);
        if placement::is_writable(&destination) {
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

/// Verschiebt das Ergebnis aus dem Zwischenordner an seinen Platz und setzt das Datum.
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
        let target = placement::unique_path(&destination.join(name));
        fs::rename(temp_dir.join(name), &target)?;
        fs::remove_dir_all(temp_dir)?;
        if settings.change_date_of_items {
            let time = if copy_date { archive_time } else { Some(SystemTime::now()) };
            set_date(&target, time);
        }
        return Ok(target);
    }

    let target = placement::unique_path(&destination.join(formats::archive_base_name(archive)));
    fs::rename(temp_dir, &target)?;
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755))?;
    if copy_date {
        set_date(&target, archive_time);
    }
    Ok(target)
}

fn set_date(path: &Path, time: Option<SystemTime>) {
    let Some(time) = time else {
        return;
    };
    if let Err(error) = placement::set_modified(path, time) {
        eprintln!("Could not set the date of {}: {error}", path.display());
    }
}

/// Ergebnis ohne Zwischenordner: das einzige Objekt selbst, sonst der Zielordner.
fn direct_result(destination: &Path, summary: &Summary) -> PathBuf {
    match summary.top_level.as_slice() {
        [single] => destination.join(single),
        _ => destination.to_path_buf(),
    }
}

/// Papierkorb und Finder nach dem Entpacken. Der Papierkorb greift nur ohne Fehler, damit kein Archiv mit unvollständig entpacktem Inhalt verloren geht.
fn after_success(settings: &Settings, volumes: &[PathBuf], result: &Path, had_errors: bool) {
    if settings.trash_archive && !had_errors {
        for volume in volumes {
            if let Err(error) = placement::move_to_trash(volume) {
                eprintln!("Could not move {} to the Trash: {error}", volume.display());
            }
        }
    }
    if settings.reveal_item {
        placement::reveal_in_finder(result);
    }
}
