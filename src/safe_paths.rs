//! Safe paths during extraction: no entry leaves the work folder, and existing files are never overwritten.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use crate::placement;

// Finder adds a shadow folder with metadata to zip archives. It is not user content.
const FINDER_METADATA_FOLDER: &str = "__MACOSX";

/// Turns an archive name into a relative path without `..`, leading slash or empty parts.
/// Returns `None` if nothing is left or the entry belongs to Finder's `__MACOSX` metadata folder.
pub fn sanitize(name: &str) -> Option<PathBuf> {
    let parts = clean_parts(name);
    if parts.first().is_none_or(is_finder_folder) {
        return None;
    }
    Some(parts.iter().collect())
}

/// True if the name belongs to Finder's `__MACOSX` metadata folder, which `sanitize` skips on purpose.
pub fn is_finder_metadata(name: &str) -> bool {
    clean_parts(name).first().is_some_and(is_finder_folder)
}

/// True for the name of Finder's metadata folder.
fn is_finder_folder(part: impl AsRef<str>) -> bool {
    part.as_ref() == FINDER_METADATA_FOLDER
}

/// The parts of a name without `.`, `..` and empty parts.
#[cfg(not(windows))]
fn clean_parts(name: &str) -> Vec<&str> {
    // Dropping `..` and the leading slash (instead of rejecting) keeps the result inside the work folder
    // by construction; this is the first line of defense against path traversal.
    name.split('/')
        .filter(|part| !matches!(*part, "" | "." | ".."))
        .collect()
}

/// The parts of a name as Windows accepts them: no `..`, drive letters, device names or trailing dots.
#[cfg(windows)]
fn clean_parts(name: &str) -> Vec<String> {
    crate::win_names::clean_parts(name)
}

/// Creates every folder of a path below `root` and makes sure none of them is a symlink or a file.
/// Otherwise a crafted archive could write outside the work folder through a symlink.
/// Returns the full path of the last folder.
pub fn real_directory(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    let mut path = root.to_path_buf();
    for part in relative {
        path.push(part);
        // `symlink_metadata` does not follow links, so a symlink shows up as "not a folder" and is refused.
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(io::Error::other(format!("{} is not a folder", path.display()))),
            // Any lookup error is treated as "missing"; a real problem (permissions) then surfaces in `create_dir`.
            Err(_) => fs::create_dir(&path)?,
        }
    }
    Ok(path)
}

/// Path of an entry that must already exist below `root`, for example the source of a hardlink.
/// Unlike [`target_in_parent`] nothing is created; every folder on the way must be a real folder.
/// Returns `NotFound` if a folder is missing and `NotADirectory` if one of them is a symlink or a file, so
/// callers can tell a refusal from a plain I/O error.
pub fn existing_in_parent(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    let mut path = root.to_path_buf();
    for part in relative.parent().unwrap_or(Path::new("")) {
        path.push(part);
        // `symlink_metadata` does not follow links: a symlinked folder on the way is refused.
        if !fs::symlink_metadata(&path)?.is_dir() {
            let message = format!("{} is not a folder", path.display());
            return Err(io::Error::new(io::ErrorKind::NotADirectory, message));
        }
    }
    Ok(path.join(relative.file_name().unwrap_or_default()))
}

/// Creates the file anew. If the name is taken, it gets a free name instead.
/// Returns the open file and the path actually used.
pub fn create_new_file(wanted: &Path) -> io::Result<(File, PathBuf)> {
    let mut options = OpenOptions::new();
    // `create_new` maps to O_EXCL: it fails on an existing file and never follows a symlink at the last
    // path component, so nothing is overwritten and no link can redirect the write.
    options.write(true).create_new(true);
    // Windows: without FILE_FLAG_OPEN_REPARSE_POINT, `CREATE_NEW` could still follow a dangling symlink
    // at the last name component.
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x0020_0000);
    match options.open(wanted) {
        Ok(file) => Ok((file, wanted.to_path_buf())),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let path = placement::unique_path(wanted);
            // Still O_EXCL: if the free name is taken in the meantime, this fails instead of overwriting.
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
        assert_eq!(sanitize("/abs/./file"), Some(PathBuf::from("abs/file")));
        assert_eq!(sanitize("__MACOSX/._bild.png"), None);
        assert_eq!(sanitize("../.."), None);
    }

    /// Pins that a junction inside the work folder is refused and nothing is created behind it.
    #[cfg(windows)]
    #[test]
    fn real_directory_refuses_a_junction() {
        let root = crate::test_support::workspace("junction-modul");
        let outside = root.join("draussen");
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(root.join("ziel/a")).unwrap();
        let junction = root.join("ziel/a/tuer");
        crate::test_support::make_junction(&junction, &outside);

        let result = real_directory(&root.join("ziel"), Path::new("a/tuer/x"));
        assert!(result.is_err(), "a junction must not count as a real folder");
        assert_eq!(
            fs::read_dir(&outside).unwrap().count(),
            0,
            "nothing may be created behind it"
        );
    }
}
