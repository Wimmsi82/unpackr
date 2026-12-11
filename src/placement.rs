//! Helpers around destinations: temp folders, unique names and modified dates.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::platform;

/// Name prefix of the hidden staging folder inside the destination.
const TEMP_FOLDER_PREFIX: &str = ".UnpackrTemp";
/// Upper bound for leftover staging folders (crashed runs) before giving up.
const MAX_TEMP_FOLDERS: u32 = 1000;

/// Creates a hidden staging folder inside the destination and returns its path.
/// Fails if the destination is not writable or all numbered names are taken.
pub fn create_temp_dir(destination: &Path) -> io::Result<PathBuf> {
    // Staging inside the destination keeps the final move on one volume, so it is a cheap rename.
    for number in 0..MAX_TEMP_FOLDERS {
        let path = destination.join(format!("{TEMP_FOLDER_PREFIX}{number}"));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("No free temporary folder"))
}

/// Returns the path itself if it is free, otherwise `name-1.ext`, `name-2.ext` and so on.
/// Never overwrites anything that exists.
pub fn unique_path(path: &Path) -> PathBuf {
    // symlink_metadata so a dangling symlink still counts as taken.
    if fs::symlink_metadata(path).is_err() {
        return path.to_path_buf();
    }
    let parent = path.parent().unwrap_or(Path::new(""));
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    // Folder names like "v1.2" have no extension to preserve.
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

/// Sets the modification date of a file or folder. Symlinks are left alone: opening one would follow it and
/// change the date of whatever it points to, possibly a file outside the destination.
pub fn set_modified(path: &Path, time: SystemTime) -> io::Result<()> {
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Ok(());
    }
    platform::open_for_times(path)?.set_modified(time)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pins that a taken name gets a numeric suffix before the extension.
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
