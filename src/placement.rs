//! Hilfen rund um Ablageorte: Zwischenordner, eindeutige Namen, Datum, Papierkorb, Finder und Quarantäne-Marke.

use std::ffi::CString;
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const QUARANTINE_ATTRIBUTE: &std::ffi::CStr = c"com.apple.quarantine";
const TEMP_FOLDER_PREFIX: &str = ".UnpackrTemp";
const MAX_TEMP_FOLDERS: u32 = 1000;

/// Benutzerordner laut Umgebung, sonst das Wurzelverzeichnis.
pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// Schreibtisch des Nutzers, der Standard-Zielordner.
pub fn desktop_dir() -> PathBuf {
    home_dir().join("Desktop")
}

/// Legt einen versteckten Zwischenordner im Zielordner an und liefert seinen Pfad.
pub fn create_temp_dir(destination: &Path) -> io::Result<PathBuf> {
    for number in 0..MAX_TEMP_FOLDERS {
        let path = destination.join(format!("{TEMP_FOLDER_PREFIX}{number}"));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("No free temporary folder"))
}

/// Liefert den Pfad selbst, wenn er frei ist, sonst `Name-1.ext`, `Name-2.ext` und so weiter.
/// Vorhandenes wird nie überschrieben.
pub fn unique_path(path: &Path) -> PathBuf {
    if fs::symlink_metadata(path).is_err() {
        return path.to_path_buf();
    }
    let parent = path.parent().unwrap_or(Path::new(""));
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    // Ordnernamen wie "v1.2" haben keine Endung, die erhalten bleiben muss.
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 && !path.is_dir() => name.split_at(dot),
        _ => (name.as_str(), ""),
    };
    let mut number = 1u32;
    loop {
        let candidate = parent.join(format!("{stem}-{number}{extension}"));
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
        number += 1;
    }
}

/// Setzt das Änderungsdatum einer Datei oder eines Ordners.
pub fn set_modified(path: &Path, time: SystemTime) -> io::Result<()> {
    File::open(path)?.set_modified(time)
}

/// Prüft, ob der Nutzer in den Ordner schreiben darf.
pub fn is_writable(directory: &Path) -> bool {
    let Ok(path) = CString::new(directory.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

/// Verschiebt eine Datei in den Papierkorb des Nutzers.
// ponytail: einfaches Verschieben nach ~/.Trash, ohne "Zurücklegen" im Finder und nur auf dem Startvolume.
// Braucht es mehr, auf NSFileManager.trashItem umstellen.
pub fn move_to_trash(path: &Path) -> io::Result<()> {
    let name = path.file_name().ok_or_else(|| io::Error::other("Path without file name"))?;
    fs::rename(path, unique_path(&home_dir().join(".Trash").join(name)))
}

/// Zeigt das Objekt im Finder. Schlägt der Aufruf fehl, bleibt das Entpacken trotzdem gültig.
pub fn reveal_in_finder(path: &Path) {
    if let Err(error) = std::process::Command::new("/usr/bin/open").arg("-R").arg(path).spawn() {
        eprintln!("Finder could not reveal {}: {error}", path.display());
    }
}

/// Liest die Quarantäne-Marke, die macOS an heruntergeladene Dateien hängt.
pub fn read_quarantine(path: &Path) -> Option<Vec<u8>> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut value = vec![0u8; 256];
    let length = unsafe {
        libc::getxattr(path.as_ptr(), QUARANTINE_ATTRIBUTE.as_ptr(), value.as_mut_ptr().cast(), value.len(), 0, 0)
    };
    if length <= 0 {
        return None;
    }
    value.truncate(length as usize);
    Some(value)
}

/// Überträgt die Quarantäne-Marke auf eine entpackte Datei, damit Gatekeeper sie weiter prüft.
pub fn apply_quarantine(file: &File, value: &[u8]) {
    unsafe {
        libc::fsetxattr(file.as_raw_fd(), QUARANTINE_ATTRIBUTE.as_ptr(), value.as_ptr().cast(), value.len(), 0, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_path_keeps_extension() {
        let directory = std::env::temp_dir().join(format!("unpackr-unique-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let file = directory.join("bild.png");
        assert_eq!(unique_path(&file), file);
        fs::write(&file, b"x").unwrap();
        assert_eq!(unique_path(&file), directory.join("bild-1.png"));
        fs::remove_dir_all(&directory).unwrap();
    }
}
