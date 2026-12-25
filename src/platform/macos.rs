//! macOS implementation of the platform layer: home folders, settings location, Trash, Finder, the quarantine flag,
//! legacy character sets via CoreFoundation and the libarchive locale and path bytes.

use std::ffi::{c_void, CString, OsStr};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::encoding::UTF8;
use crate::placement;

/// Extended attribute macOS sets on downloaded files.
const QUARANTINE_ATTRIBUTE: &std::ffi::CStr = c"com.apple.quarantine";

/// Mirror of CoreFoundation's `CFRange`.
#[repr(C)]
struct CFRange {
    location: isize,
    length: isize,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringCreateWithBytes(
        allocator: *const c_void,
        bytes: *const u8,
        length: isize,
        encoding: u32,
        is_external: u8,
    ) -> *const c_void;
    fn CFStringGetLength(string: *const c_void) -> isize;
    fn CFStringGetBytes(
        string: *const c_void,
        range: CFRange,
        encoding: u32,
        loss_byte: u8,
        is_external: u8,
        buffer: *mut u8,
        capacity: isize,
        used: *mut isize,
    ) -> isize;
    fn CFRelease(object: *const c_void);
}

/// The user's home folder from `$HOME`, falling back to the filesystem root.
pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

/// The user's Desktop, the default destination.
pub fn desktop_dir() -> PathBuf {
    home_dir().join("Desktop")
}

/// Location of the settings file inside the user's Application Support folder.
pub fn settings_file() -> PathBuf {
    home_dir().join("Library/Application Support/Unpackr/settings.txt")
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
    fs::rename(path, placement::unique_path(&home_dir().join(".Trash").join(name)))
}

/// Reveals the item in Finder. A failure is only logged, the extraction stays valid.
pub fn reveal(path: &Path) {
    if let Err(error) = std::process::Command::new("/usr/bin/open").arg("-R").arg(path).spawn() {
        eprintln!("Finder could not reveal {}: {error}", path.display());
    }
}

/// Reads the quarantine flag macOS attaches to downloaded files.
/// Returns `None` if the file has no flag or it cannot be read.
pub fn read_origin_mark(path: &Path) -> Option<Vec<u8>> {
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
/// The path is unused here, the flag is set through the open handle.
pub fn apply_origin_mark(file: &File, _path: &Path, value: &[u8]) {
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

/// Opens a file or folder so its modification date can be set.
pub fn open_for_times(path: &Path) -> io::Result<File> {
    File::open(path)
}

/// Sets the permission bits of an open file. Best effort: the file is still usable if this fails.
pub fn set_file_mode(file: &File, mode: u32) {
    let _ = file.set_permissions(fs::Permissions::from_mode(mode));
}

/// Sets the permission bits of a folder.
pub fn set_folder_mode(path: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

/// Identity of the item at `path` as `(device, inode)`. A symlink is not followed.
pub fn identity(path: &Path) -> io::Result<(u64, u64)> {
    let metadata = fs::symlink_metadata(path)?;
    Ok((metadata.dev(), metadata.ino()))
}

/// Identity of an open file, comparable with [`identity`].
pub fn file_identity(file: &File) -> io::Result<(u64, u64)> {
    let metadata = file.metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}

/// Opens an existing file for writing without emptying it. Fails if `path` is a symlink.
pub fn open_for_writing(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).custom_flags(libc::O_NOFOLLOW).open(path)
}

/// Creates a symlink at `path` whose target is stored unchanged.
pub fn create_symlink(target: &[u8], path: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(OsStr::from_bytes(target), path)
}

/// Converts bytes in the given CoreFoundation character set to text. `None` if the bytes are invalid there.
pub fn decode_legacy(bytes: &[u8], encoding: u32) -> Option<String> {
    unsafe {
        let string = CFStringCreateWithBytes(std::ptr::null(), bytes.as_ptr(), bytes.len().cast_signed(), encoding, 0);
        if string.is_null() {
            return None;
        }
        let range = CFRange {
            location: 0,
            length: CFStringGetLength(string),
        };
        // One UTF-16 unit needs at most three bytes in UTF-8.
        let mut buffer = vec![0u8; range.length.cast_unsigned() * 3 + 1];
        let mut used: isize = 0;
        CFStringGetBytes(
            string,
            range,
            UTF8,
            b'?',
            0,
            buffer.as_mut_ptr(),
            buffer.len().cast_signed(),
            &raw mut used,
        );
        CFRelease(string);
        buffer.truncate(used.cast_unsigned());
        String::from_utf8(buffer).ok()
    }
}

/// Sets the character environment to UTF-8 so libarchive can return Unicode names from 7z and RAR.
pub fn use_utf8_locale() {
    // SAFETY: both arguments are valid; the C string literal is NUL-terminated and static.
    unsafe {
        libc::setlocale(libc::LC_CTYPE, c"en_US.UTF-8".as_ptr());
    }
}

/// The raw bytes of a path, as handed to libarchive's file-name based open call.
pub fn path_bytes(path: &Path) -> Vec<u8> {
    path.as_os_str().as_bytes().to_vec()
}

/// Renames `from` to `to`. On macOS this is the plain POSIX rename, which replaces an existing `to`;
/// only the Windows version refuses to.
pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}
