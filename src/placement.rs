//! Helpers around destinations: temp folders, unique names, modified dates, trash, Finder and the quarantine flag.

use std::ffi::CString;
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Extended attribute macOS sets on downloaded files.
const QUARANTINE_ATTRIBUTE: &std::ffi::CStr = c"com.apple.quarantine";
/// Name prefix of the hidden staging folder inside the destination.
const TEMP_FOLDER_PREFIX: &str = ".UnpackrTemp";
/// Upper bound for leftover staging folders (crashed runs) before giving up.
const MAX_TEMP_FOLDERS: u32 = 1000;

/// The user's home folder from `$HOME`, falling back to the filesystem root.
pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

/// The user's Desktop, the default destination.
pub fn desktop_dir() -> PathBuf {
    home_dir().join("Desktop")
}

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
    File::open(path)?.set_modified(time)
}

/// True if the user may write into the folder. Uses `access(2)`, which honors ACLs.
/// Returns false for paths containing a NUL byte.
pub fn is_writable(directory: &Path) -> bool {
    let Ok(path) = CString::new(directory.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

/// Moves a file into the user's Trash, renaming on a name clash.
// Limitation: plain move to ~/.Trash, no "Put Back" in Finder, startup volume only.
// If more is needed, switch to NSFileManager.trashItem.
pub fn move_to_trash(path: &Path) -> io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("Path without file name"))?;
    fs::rename(path, unique_path(&home_dir().join(".Trash").join(name)))
}

/// Reveals the item in Finder. A failure is only logged, the extraction stays valid.
pub fn reveal_in_finder(path: &Path) {
    if let Err(error) = std::process::Command::new("/usr/bin/open").arg("-R").arg(path).spawn() {
        eprintln!("Finder could not reveal {}: {error}", path.display());
    }
}

/// Reads the quarantine flag macOS attaches to downloaded files.
/// Returns `None` if the file has no flag or it cannot be read.
pub fn read_quarantine(path: &Path) -> Option<Vec<u8>> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    // 256 bytes is ample: the flag is a short "flags;time;agent;uuid" string.
    let mut value = vec![0u8; 256];
    let length = unsafe {
        libc::getxattr(
            path.as_ptr(),
            QUARANTINE_ATTRIBUTE.as_ptr(),
            value.as_mut_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    if length <= 0 {
        return None;
    }
    value.truncate(length.cast_unsigned());
    Some(value)
}

/// Copies the quarantine flag onto an extracted file so Gatekeeper keeps checking it.
/// Best effort: a failed `fsetxattr` is ignored, the file is still extracted.
pub fn apply_quarantine(file: &File, value: &[u8]) {
    unsafe {
        libc::fsetxattr(
            file.as_raw_fd(),
            QUARANTINE_ATTRIBUTE.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            0,
        );
    }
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
