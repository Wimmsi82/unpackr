//! Thin, safe wrapper around the system libarchive.
//! It reads entry headers and contents; writing to disk happens in `unpacker.rs`.

mod ffi;

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::PathBuf;

use crate::platform;
#[cfg(not(windows))]
use ffi::archive_read_open_filenames;
#[cfg(windows)]
use ffi::archive_read_open_filenames_w;
use ffi::{
    archive_entry_filetype, archive_entry_hardlink, archive_entry_mtime, archive_entry_mtime_is_set,
    archive_entry_pathname, archive_entry_pathname_utf8, archive_entry_perm, archive_entry_size, archive_entry_symlink,
    archive_error_string, archive_filter_bytes, archive_filter_count, archive_format, archive_read_add_passphrase,
    archive_read_data_block, archive_read_free, archive_read_new, archive_read_next_header,
    archive_read_set_passphrase_callback, archive_read_support_filter_all, archive_read_support_format_7zip,
    archive_read_support_format_ar, archive_read_support_format_cab, archive_read_support_format_cpio,
    archive_read_support_format_iso9660, archive_read_support_format_lha, archive_read_support_format_rar,
    archive_read_support_format_rar5, archive_read_support_format_raw, archive_read_support_format_tar,
    archive_read_support_format_warc, archive_read_support_format_xar, archive_read_support_format_zip, RawArchive,
    RawEntry, SupportFunction, ARCHIVE_EOF, ARCHIVE_OK, ARCHIVE_RETRY, ARCHIVE_WARN, FORMAT_BASE_MASK, FORMAT_RAW,
};

// POSIX `st_mode` file type bits, as returned by `archive_entry_filetype()`.
const FILE_TYPE_MASK: u16 = 0o170_000;
const TYPE_REGULAR: u16 = 0o100_000;
const TYPE_DIRECTORY: u16 = 0o040_000;
const TYPE_SYMLINK: u16 = 0o120_000;
// Larger read blocks save syscalls; 1 MB gave most of the gain when measured.
const READ_BLOCK_SIZE: usize = 1024 * 1024;
// libarchive asks for a retry on transient read errors. Without a cap a broken archive would hang forever.
const MAX_RETRIES: usize = 8;

// Deliberately without mtree and "empty": both would accept plain text files and empty files as archives.
const FORMATS: [SupportFunction; 13] = [
    archive_read_support_format_7zip,
    archive_read_support_format_ar,
    archive_read_support_format_cab,
    archive_read_support_format_cpio,
    archive_read_support_format_iso9660,
    archive_read_support_format_lha,
    archive_read_support_format_rar,
    archive_read_support_format_rar5,
    archive_read_support_format_tar,
    archive_read_support_format_warc,
    archive_read_support_format_xar,
    archive_read_support_format_zip,
    archive_read_support_format_raw,
];

/// Kind of an archive entry.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EntryKind {
    File,
    Directory,
    Symlink,
    Hardlink,
    /// Devices, FIFOs, sockets and anything else that is skipped on extraction.
    Other,
}

/// Header data of an entry. Names stay raw bytes because the character set is only known later.
pub struct EntryInfo {
    pub raw_path: Vec<u8>,
    pub kind: EntryKind,
    /// Unix permission bits; 0 means the archive did not store any.
    pub permissions: u32,
    /// Modification time in seconds since the Unix epoch, if the archive stores one.
    pub modified: Option<i64>,
    /// Target of a symlink or hardlink.
    pub link_target: Option<Vec<u8>>,
    /// Declared size of the content in bytes, 0 if unknown. Hardlinks usually carry none.
    pub content_size: u64,
}

/// Result of `next_block`: a chunk of data, or the end of the entry with the file's full length.
pub enum Block<'a> {
    Data(DataBlock<'a>),
    End(u64),
}

/// A chunk of content and its position in the target file.
pub struct DataBlock<'a> {
    pub bytes: &'a [u8],
    pub offset: u64,
}

/// Supplies a password, or `None` if the user cancels.
pub type PasswordProvider<'a> = Box<dyn FnMut() -> Option<String> + 'a>;

/// State behind libarchive's passphrase callback: the provider and the last password handed out.
struct PassphraseState<'a> {
    provider: PasswordProvider<'a>,
    // libarchive only borrows the returned pointer, so the string has to stay alive after the callback returns.
    current: Option<CString>,
}

/// An open archive. Entries arrive in order through `next_entry`.
pub struct ArchiveReader<'a> {
    raw: *mut RawArchive,
    // Set when reading the content of the current entry failed.
    content_failed: bool,
    // libarchive keeps a pointer to this state, so it must live as long as the archive.
    _passphrase: Box<PassphraseState<'a>>,
}

/// Passphrase callback registered with libarchive. Returns a pointer to the password, or null to give up.
///
/// # Safety
/// `client_data` must be the `PassphraseState` pointer registered in `ArchiveReader::open`, and libarchive
/// must not call this concurrently.
unsafe extern "C" fn passphrase_trampoline(_archive: *mut RawArchive, client_data: *mut c_void) -> *const c_char {
    // SAFETY: `client_data` is the boxed state registered in `open`, which outlives the archive handle.
    let state = unsafe { &mut *client_data.cast::<PassphraseState>() };
    let Some(text) = (state.provider)() else {
        return std::ptr::null();
    };
    // A password with an interior NUL cannot be passed to C, so it counts as cancelled.
    match CString::new(text) {
        Ok(passphrase) => state.current.insert(passphrase).as_ptr(),
        Err(_) => std::ptr::null(),
    }
}

/// Opens the volumes with libarchive's narrow-name call, handing over the raw bytes of each path.
/// Returns libarchive's code, or "Invalid file path" if a path contains a NUL byte.
#[cfg(not(windows))]
fn open_volumes(raw: *mut RawArchive, volumes: &[PathBuf]) -> Result<c_int, String> {
    let names: Vec<CString> = volumes
        .iter()
        .map(|path| CString::new(platform::path_bytes(path)).map_err(|_| "Invalid file path".to_string()))
        .collect::<Result<_, _>>()?;
    // libarchive expects a NULL-terminated array of file names.
    let mut pointers: Vec<*const c_char> = names.iter().map(|name| name.as_ptr()).collect();
    pointers.push(std::ptr::null());
    // SAFETY: `raw` is a valid handle and `pointers` is NULL-terminated; `names` stays alive until the call returns.
    Ok(unsafe { archive_read_open_filenames(raw, pointers.as_ptr(), READ_BLOCK_SIZE) })
}

/// Opens the volumes with libarchive's wide-name call, because a Windows path need not be valid UTF-8.
/// Returns libarchive's code, or "Invalid file path" if a path contains a NUL character.
#[cfg(windows)]
fn open_volumes(raw: *mut RawArchive, volumes: &[PathBuf]) -> Result<c_int, String> {
    let names: Vec<Vec<u16>> = volumes
        .iter()
        .map(|path| {
            let wide = platform::path_wide(path);
            // The last unit is the terminator; any earlier NUL would cut the name short.
            if wide[..wide.len() - 1].contains(&0) {
                return Err("Invalid file path".to_string());
            }
            Ok(wide)
        })
        .collect::<Result<_, _>>()?;
    // libarchive expects a NULL-terminated array of file names.
    let mut pointers: Vec<*const u16> = names.iter().map(Vec::as_ptr).collect();
    pointers.push(std::ptr::null());
    // SAFETY: `raw` is a valid handle and `pointers` is NULL-terminated; `names` stays alive until the call returns.
    Ok(unsafe { archive_read_open_filenames_w(raw, pointers.as_ptr(), READ_BLOCK_SIZE) })
}

impl<'a> ArchiveReader<'a> {
    /// Opens an archive made of one or more volumes. Errors come back as libarchive's message text.
    pub fn open(
        volumes: &[PathBuf],
        known_password: Option<&str>,
        provider: PasswordProvider<'a>,
    ) -> Result<Self, String> {
        // SAFETY: `archive_read_new` has no preconditions; a null result is handled right below.
        let raw = unsafe { archive_read_new() };
        if raw.is_null() {
            return Err("Not enough memory".to_string());
        }
        let mut passphrase = Box::new(PassphraseState {
            provider,
            current: None,
        });
        // SAFETY: `raw` is a valid, freshly created handle. The registered pointer targets the boxed state,
        // which is stored in the returned reader and therefore outlives every callback.
        unsafe {
            archive_read_support_filter_all(raw);
            for support in FORMATS {
                support(raw);
            }
            // libarchive copies the passphrase, so the temporary CString may be dropped afterwards.
            if let Some(password) = known_password.and_then(|text| CString::new(text).ok()) {
                archive_read_add_passphrase(raw, password.as_ptr());
            }
            let state: *mut PassphraseState = std::ptr::from_mut(passphrase.as_mut());
            archive_read_set_passphrase_callback(raw, state.cast::<c_void>(), Some(passphrase_trampoline));
        }
        // From here on `Drop` frees the handle, also on the early error return below.
        let reader = ArchiveReader {
            raw,
            content_failed: false,
            _passphrase: passphrase,
        };
        let code = open_volumes(raw, volumes)?;
        // A warning on open is not fatal; the archive is still readable.
        if code != ARCHIVE_OK && code != ARCHIVE_WARN {
            return Err(reader.last_error());
        }
        Ok(reader)
    }

    /// Returns the next entry, or `None` at the end of the archive.
    pub fn next_entry(&mut self) -> Result<Option<EntryInfo>, String> {
        let mut entry: *mut RawEntry = std::ptr::null_mut();
        for _ in 0..MAX_RETRIES {
            // SAFETY: `self.raw` is a valid open archive and `entry` is a valid out pointer.
            match unsafe { archive_read_next_header(self.raw, &raw mut entry) } {
                ARCHIVE_EOF => return Ok(None),
                // Try again; the retry cap is the loop bound.
                ARCHIVE_RETRY => {}
                // SAFETY: on OK or WARN libarchive has set `entry` to a header valid until the next read call.
                ARCHIVE_OK | ARCHIVE_WARN => {
                    self.content_failed = false;
                    return Ok(Some(unsafe { describe(entry) }));
                }
                _ => return Err(self.last_error()),
            }
        }
        Err(self.last_error())
    }

    /// Returns the next data block of the current entry without copying. The block belongs to libarchive and
    /// is valid until the next call. Gaps before a block read as zeros (sparse files).
    pub fn next_block(&mut self) -> Result<Block<'_>, String> {
        let mut buffer: *const c_void = std::ptr::null();
        let mut size = 0usize;
        let mut offset = 0i64;
        for _ in 0..MAX_RETRIES {
            // SAFETY: `self.raw` is valid and the three out pointers refer to live locals.
            let code = unsafe { archive_read_data_block(self.raw, &raw mut buffer, &raw mut size, &raw mut offset) };
            // The end of a file with a trailing gap is only visible in the offset that comes with EOF.
            let position = u64::try_from(offset).map_err(|_| "Invalid position in archive".to_string());
            match code {
                ARCHIVE_EOF => return Ok(Block::End(position?)),
                ARCHIVE_RETRY => {}
                // Warnings while reading data (for example truncated entries) count as errors, like in archive_read_data.
                ARCHIVE_OK => {
                    if buffer.is_null() && size > 0 {
                        return Err("Data block without content".to_string());
                    }
                    let bytes = if size == 0 {
                        &[][..]
                    } else {
                        // SAFETY: libarchive returned `size` readable bytes at `buffer` (non-null checked above).
                        // The borrow is tied to `&mut self`, so it cannot outlive the next libarchive call.
                        unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), size) }
                    };
                    return Ok(Block::Data(DataBlock {
                        bytes,
                        offset: position?,
                    }));
                }
                _ => break,
            }
        }
        self.content_failed = true;
        Err(self.last_error())
    }

    /// True if the content of the latest entry could not be read completely.
    pub fn content_failed(&self) -> bool {
        self.content_failed
    }

    /// True if libarchive recognized no archive format and just passes the file through.
    pub fn is_raw(&self) -> bool {
        // SAFETY: `self.raw` is a valid open archive.
        unsafe { archive_format(self.raw) & FORMAT_BASE_MASK == FORMAT_RAW }
    }

    /// True if the file is compressed (gzip, bzip2, xz and similar).
    pub fn is_compressed(&self) -> bool {
        // The last filter is always the file itself, so compression only exists from two filters on.
        // SAFETY: `self.raw` is a valid open archive.
        unsafe { archive_filter_count(self.raw) > 1 }
    }

    /// Bytes read from the archive files so far, the basis for progress.
    pub fn consumed_bytes(&self) -> u64 {
        // Index -1 selects the last filter, i.e. the position in the archive file itself. A negative
        // value (unknown) is clamped to 0.
        // SAFETY: `self.raw` is a valid open archive.
        let bytes = unsafe { archive_filter_bytes(self.raw, -1) };
        u64::try_from(bytes).unwrap_or(0)
    }

    /// Last error message from libarchive, or a generic text if there is none.
    fn last_error(&self) -> String {
        // SAFETY: `self.raw` is valid; the returned string is NUL-terminated and copied before the next call.
        let text = unsafe { archive_error_string(self.raw) };
        if text.is_null() {
            return "Unknown error".to_string();
        }
        // SAFETY: `text` is non-null and NUL-terminated, see above.
        unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned()
    }
}

impl Drop for ArchiveReader<'_> {
    /// Frees the libarchive handle.
    fn drop(&mut self) {
        // SAFETY: `self.raw` is valid and freed exactly once, here.
        unsafe {
            archive_read_free(self.raw);
        }
    }
}

/// Copies a C string into owned bytes; `None` for a null pointer.
///
/// # Safety
/// `text` must be null or point to a NUL-terminated string.
unsafe fn bytes_of(text: *const c_char) -> Option<Vec<u8>> {
    if text.is_null() {
        return None;
    }
    Some(CStr::from_ptr(text).to_bytes().to_vec())
}

/// Reads the header fields of an entry into an owned `EntryInfo`.
///
/// # Safety
/// `entry` must be a valid entry returned by libarchive and not yet invalidated by a later read call.
unsafe fn describe(entry: *mut RawEntry) -> EntryInfo {
    // Fall back to the UTF-8 name when the locale-dependent plain name is missing.
    let raw_path = bytes_of(archive_entry_pathname(entry))
        .or_else(|| bytes_of(archive_entry_pathname_utf8(entry)))
        .unwrap_or_default();
    let hardlink = bytes_of(archive_entry_hardlink(entry));
    let kind = match archive_entry_filetype(entry) & FILE_TYPE_MASK {
        // A hardlink entry can also carry a regular-file type, so the link check must come first.
        _ if hardlink.is_some() => EntryKind::Hardlink,
        TYPE_REGULAR => EntryKind::File,
        TYPE_DIRECTORY => EntryKind::Directory,
        TYPE_SYMLINK => EntryKind::Symlink,
        // Some formats (for example raw data streams) set no type. If the entry has content, it is a file.
        0 if archive_entry_size(entry) >= 0 => EntryKind::File,
        _ => EntryKind::Other,
    };
    let link_target = hardlink.or_else(|| bytes_of(archive_entry_symlink(entry)));
    let modified = (archive_entry_mtime_is_set(entry) != 0).then(|| archive_entry_mtime(entry));
    EntryInfo {
        raw_path,
        kind,
        permissions: u32::from(archive_entry_perm(entry)),
        modified,
        link_target,
        content_size: u64::try_from(archive_entry_size(entry)).unwrap_or(0),
    }
}
