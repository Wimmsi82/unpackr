//! Windows implementation of the platform layer: known folders, settings location, Recycle Bin, Explorer,
//! the Mark of the Web, file identity and a no-replace rename.

use std::ffi::{c_char, c_int, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::ptr;

use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandle, MoveFileExW, BY_HANDLE_FILE_INFORMATION};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, SHFileOperationW, SHGetKnownFolderPath, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI,
    FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW,
};

/// `FILE_WRITE_ATTRIBUTES`: enough to set timestamps, nothing else.
const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
/// `FILE_FLAG_BACKUP_SEMANTICS` (needed to open folders) and `FILE_FLAG_OPEN_REPARSE_POINT` (never follow a link).
const OPEN_ITEM_ITSELF: u32 = 0x0200_0000 | 0x0020_0000;
/// Longest Mark of the Web we accept. A real one is a few dozen bytes.
const MAX_ORIGIN_MARK: usize = 4096;
/// Name of the alternate data stream Windows uses for the Mark of the Web.
const ORIGIN_STREAM: &str = ":Zone.Identifier";

extern "C" {
    fn setlocale(category: c_int, locale: *const c_char) -> *mut c_char;
}

/// The user's home folder, falling back to the drive root.
pub fn home_dir() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("C:\\"))
}

/// The user's Desktop, the default destination. Asks the shell, because the folder can be redirected.
pub fn desktop_dir() -> PathBuf {
    known_desktop().unwrap_or_else(|| home_dir().join("Desktop"))
}

/// Asks the shell for the Desktop folder. `None` if the call fails.
fn known_desktop() -> Option<PathBuf> {
    let mut raw: *mut u16 = ptr::null_mut();
    // SAFETY: the folder id is a valid static GUID, the token is null (current user) and `raw` is a valid
    // out-pointer. On return `raw` is null or points to a NUL-terminated UTF-16 string owned by COM.
    let result = unsafe { SHGetKnownFolderPath(&FOLDERID_Desktop, 0, ptr::null_mut(), &raw mut raw) };
    let path = if result >= 0 && !raw.is_null() {
        // SAFETY: `raw` is non-null and NUL-terminated, so the scan stops inside the allocation.
        let units = unsafe {
            let mut length = 0;
            while *raw.add(length) != 0 {
                length += 1;
            }
            std::slice::from_raw_parts(raw, length)
        };
        Some(PathBuf::from(OsString::from_wide(units)))
    } else {
        None
    };
    // SAFETY: the documentation requires freeing the buffer whether or not the call succeeded; null is allowed.
    unsafe { CoTaskMemFree(raw.cast()) };
    path
}

/// Location of the settings file inside the user's roaming application data.
pub fn settings_file() -> PathBuf {
    std::env::var_os("APPDATA")
        .map_or_else(|| home_dir().join("AppData\\Roaming"), PathBuf::from)
        .join("Unpackr\\settings.txt")
}

/// True if the user may create files in the folder. Windows has no cheap permission query that honors ACLs,
/// so this creates and removes a probe file.
pub fn is_writable(directory: &Path) -> bool {
    let probe = directory.join(format!(".UnpackrProbe{}", std::process::id()));
    let created = OpenOptions::new().write(true).create_new(true).open(&probe).is_ok();
    if created {
        let _ = fs::remove_file(&probe);
    }
    created
}

/// Moves a file or folder into the Recycle Bin. Where no bin exists, Windows asks before deleting for good;
/// declining counts as a failure.
pub fn move_to_trash(path: &Path) -> io::Result<()> {
    let mut from = path_wide(&std::path::absolute(path)?);
    // The first NUL ends the name, so an embedded one would silently shorten or split the list.
    if from[..from.len() - 1].contains(&0) {
        return Err(io::Error::other("Path contains a NUL character"));
    }
    // SHFileOperationW wants a list of names ended by a second NUL.
    from.push(0);
    // SAFETY: SHFILEOPSTRUCTW is plain data and all-zero is valid (null pointers, no flags, no window).
    let mut operation: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    operation.wFunc = FO_DELETE;
    operation.pFrom = from.as_ptr();
    // FOF_WANTNUKEWARNING makes Windows ask the user before deleting for good where there is no Recycle Bin.
    let flags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING;
    // The crate types the flag constants as u32 while the struct field is a 16-bit WORD; all five fit.
    operation.fFlags = u16::try_from(flags).unwrap_or(0);
    // SAFETY: `operation` is fully initialised and `from` outlives the call.
    let result = unsafe { SHFileOperationW(&raw mut operation) };
    if result != 0 || operation.fAnyOperationsAborted != 0 {
        return Err(io::Error::other("Could not move to the Recycle Bin"));
    }
    Ok(())
}

/// Reveals the item in Explorer. A failure is only logged, the extraction stays valid.
pub fn reveal(path: &Path) {
    let Some(explorer) = explorer_path() else {
        eprintln!("Explorer could not reveal {}: Windows folder unknown", path.display());
        return;
    };
    // Full path on purpose: a bare "explorer.exe" is looked up in the folder of the running exe first,
    // and an extracted file of that name would be started instead.
    let command = std::process::Command::new(explorer)
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn();
    if let Err(error) = command {
        eprintln!("Explorer could not reveal {}: {error}", path.display());
    }
}

/// Full path of the system's `explorer.exe`, or `None` if the Windows folder is unknown.
fn explorer_path() -> Option<PathBuf> {
    windows_directory().map(|directory| directory.join("explorer.exe"))
}

/// The Windows folder, for example `C:\Windows`. `None` if the system call fails.
fn windows_directory() -> Option<PathBuf> {
    let mut buffer = [0u16; 260];
    // SAFETY: the buffer is valid for the length passed.
    let length = unsafe { GetWindowsDirectoryW(buffer.as_mut_ptr(), 260) } as usize;
    // 0 is a failure, a value above the size means the buffer was too small.
    if length == 0 || length > buffer.len() {
        return None;
    }
    Some(PathBuf::from(OsString::from_wide(&buffer[..length])))
}

/// The alternate data stream that carries the Mark of the Web for `path`.
fn origin_stream(path: &Path) -> PathBuf {
    let mut stream = path.as_os_str().to_owned();
    stream.push(ORIGIN_STREAM);
    PathBuf::from(stream)
}

/// Reads the Mark of the Web (`Zone.Identifier`) of a downloaded file.
/// Returns `None` if the file has none, it cannot be read or it is implausibly long.
pub fn read_origin_mark(path: &Path) -> Option<Vec<u8>> {
    let mut value = Vec::new();
    let limit = u64::try_from(MAX_ORIGIN_MARK + 1).ok()?;
    File::open(origin_stream(path))
        .ok()?
        .take(limit)
        .read_to_end(&mut value)
        .ok()?;
    (value.len() <= MAX_ORIGIN_MARK).then_some(value)
}

/// Copies the Mark of the Web onto an extracted file so `SmartScreen` keeps checking it.
/// Best effort: a failed write is ignored (for example on FAT drives), the file is still extracted.
/// The open handle is unused here, the stream is written through the path.
pub fn apply_origin_mark(_file: &File, path: &Path, value: &[u8]) {
    // FILE_FLAG_OPEN_REPARSE_POINT: if another process swapped the fresh file for a link, write to the link
    // itself instead of following it.
    let stream = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .custom_flags(0x0020_0000)
        .open(origin_stream(path));
    if let Ok(mut stream) = stream {
        let _ = io::Write::write_all(&mut stream, value);
    }
}

/// Opens a file or folder so its modification date can be set, without following a link.
pub fn open_for_times(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .custom_flags(OPEN_ITEM_ITSELF)
        .open(path)
}

/// Windows has no permission bits to restore. Does nothing.
pub fn set_file_mode(_file: &File, _mode: u32) {}

/// Windows has no permission bits to restore. Does nothing.
#[allow(clippy::unnecessary_wraps)] // same signature as the macOS version
pub fn set_folder_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// Identity of the item at `path` as `(volume serial number, file index)`. A link is not followed.
pub fn identity(path: &Path) -> io::Result<(u64, u64)> {
    let file = OpenOptions::new()
        .access_mode(0)
        .custom_flags(OPEN_ITEM_ITSELF)
        .open(path)?;
    file_identity(&file)
}

/// Identity of an open file, comparable with [`identity`].
pub fn file_identity(file: &File) -> io::Result<(u64, u64)> {
    // SAFETY: BY_HANDLE_FILE_INFORMATION is plain data and all-zero is valid.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `file` keeps the handle open during the call, and `info` is a valid out-pointer.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut info) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok((u64::from(info.dwVolumeSerialNumber), index))
}

/// Opens an existing file for writing without emptying it. A link is opened itself instead of being followed, so
/// its identity never matches a file the job created.
pub fn open_for_writing(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).custom_flags(OPEN_ITEM_ITSELF).open(path)
}

/// Always `None` on Windows. libarchive already hands names over as UTF-8 here, so the raw bytes that a
/// legacy character set would need never arrive.
pub fn decode_legacy(_bytes: &[u8], _encoding: u32) -> Option<String> {
    None
}

/// Sets the C runtime's character environment to UTF-8 so libarchive can return Unicode names from 7z and RAR.
pub fn use_utf8_locale() {
    // SAFETY: 2 is LC_CTYPE in the Microsoft C runtime; the C string literal is NUL-terminated and static.
    unsafe {
        setlocale(2, c".UTF-8".as_ptr());
    }
}

/// Renames `from` to `to` and fails if `to` already exists. `fs::rename` would replace it on Windows.
pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (path_wide(from), path_wide(to));
    // The first NUL ends a name, so an embedded one would silently rename to a shortened path.
    if from[..from.len() - 1].contains(&0) || to[..to.len() - 1].contains(&0) {
        return Err(io::Error::other("Path contains a NUL character"));
    }
    // SAFETY: both buffers are NUL-terminated UTF-16 and outlive the call. Flag 0 means no replacing.
    let ok = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The path as NUL-terminated UTF-16, as the wide Windows calls and libarchive expect it.
pub fn path_wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pins that `reveal` starts the system's Explorer by absolute path and never one next to the running exe.
    #[test]
    fn reveal_uses_the_system_explorer() {
        let explorer = explorer_path().expect("the Windows folder is known on every Windows system");
        assert!(explorer.is_absolute(), "{}", explorer.display());
        let name = explorer.file_name().and_then(|name| name.to_str());
        assert!(name.is_some_and(|name| name.eq_ignore_ascii_case("explorer.exe")));
        let own_folder = std::env::current_exe().unwrap().parent().map(Path::to_path_buf);
        assert_ne!(explorer.parent().map(Path::to_path_buf), own_folder);
    }
}
