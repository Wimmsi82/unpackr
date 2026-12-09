//! Sichere Pfade beim Entpacken: kein Eintrag verlässt den Arbeitsordner, und Vorhandenes wird nie überschrieben.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use crate::placement;

// Finder legt in Zip-Archiven einen Schattenordner mit Metadaten an. Er ist kein Inhalt des Nutzers.
const FINDER_METADATA_FOLDER: &str = "__MACOSX";

/// Macht aus einem Archivnamen einen Pfad ohne `..`, ohne führenden Schrägstrich und ohne leere Teile.
pub fn sanitize(name: &str) -> Option<PathBuf> {
    let parts: Vec<&str> = name.split('/').filter(|part| !matches!(*part, "" | "." | "..")).collect();
    if parts.is_empty() || parts[0] == FINDER_METADATA_FOLDER {
        return None;
    }
    Some(parts.iter().collect())
}

/// Legt alle Ordner eines Pfads an und stellt sicher, dass keiner davon ein Symlink oder eine Datei ist.
/// Sonst könnte ein präpariertes Archiv über einen Symlink aus dem Arbeitsordner hinaus schreiben.
pub fn real_directory(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    let mut path = root.to_path_buf();
    for part in relative {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(io::Error::other(format!("{} is not a folder", path.display()))),
            Err(_) => fs::create_dir(&path)?,
        }
    }
    Ok(path)
}

/// Zielpfad eines Eintrags. Die Ordner darüber werden angelegt und geprüft.
pub fn target_in_parent(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    let parent = real_directory(root, relative.parent().unwrap_or(Path::new("")))?;
    Ok(parent.join(relative.file_name().unwrap_or_default()))
}

/// Legt die Datei neu an. Ist der Name belegt, bekommt sie einen freien Namen.
pub fn create_new_file(wanted: &Path) -> io::Result<(File, PathBuf)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    match options.open(wanted) {
        Ok(file) => Ok((file, wanted.to_path_buf())),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let path = placement::unique_path(wanted);
            Ok((options.open(&path)?, path))
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_escapes() {
        assert_eq!(sanitize("../../etc/passwd"), Some(PathBuf::from("etc/passwd")));
        assert_eq!(sanitize("/abs/./datei"), Some(PathBuf::from("abs/datei")));
        assert_eq!(sanitize("__MACOSX/._bild.png"), None);
        assert_eq!(sanitize("../.."), None);
    }
}
