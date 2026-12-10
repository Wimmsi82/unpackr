//! Thin, safe wrapper around macOS's system libarchive.
//! It reads entry headers and contents; writing to disk happens in `unpacker.rs`.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

// Return codes of libarchive's `ARCHIVE_*` macros (archive.h).
const ARCHIVE_EOF: c_int = 1;
const ARCHIVE_OK: c_int = 0;
const ARCHIVE_RETRY: c_int = -10;
const ARCHIVE_WARN: c_int = -20;
// `archive_format()` returns the format family in the upper bits and a variant in the lower ones.
const FORMAT_BASE_MASK: c_int = 0x00ff_0000;
const FORMAT_RAW: c_int = 0x9_0000;
// POSIX `st_mode` file type bits, as returned by `archive_entry_filetype()`.
const FILE_TYPE_MASK: u16 = 0o170_000;
const TYPE_REGULAR: u16 = 0o100_000;
const TYPE_DIRECTORY: u16 = 0o040_000;
const TYPE_SYMLINK: u16 = 0o120_000;
// Larger read blocks save syscalls; 1 MB gave most of the gain when measured.
const READ_BLOCK_SIZE: usize = 1024 * 1024;
// libarchive asks for a retry on transient read errors. Without a cap a broken archive would hang forever.
const MAX_RETRIES: usize = 8;

/// Opaque handle for libarchive's `struct archive`.
#[repr(C)]
struct RawArchive {
    _private: [u8; 0],
}

/// Opaque handle for libarchive's `struct archive_entry`.
#[repr(C)]
struct RawEntry {
    _private: [u8; 0],
}

/// C callback that supplies a passphrase for an encrypted archive.
type PassphraseCallback = unsafe extern "C" fn(*mut RawArchive, *mut c_void) -> *const c_char;
/// One of the `archive_read_support_format_*` registration functions.
type SupportFunction = unsafe extern "C" fn(*mut RawArchive) -> c_int;

// Raw declarations for the system `libarchive.2.dylib` (macOS ships it in /usr/lib). Symbol names, argument
// types and return codes follow archive.h and archive_entry.h; the C semantics are documented in the
// libarchive man pages (archive_read(3), archive_entry(3)). Safe use lives in `ArchiveReader` below.
#[cfg_attr(target_os = "macos", link(name = "archive.2"))]
extern "C" {
    fn archive_read_new() -> *mut RawArchive;
    fn archive_read_free(archive: *mut RawArchive) -> c_int;
    fn archive_read_support_filter_all(archive: *mut RawArchive) -> c_int;
    fn archive_read_support_format_7zip(archive: *mut RawArchive) -> c_int;
    fn archive_read_support_format_ar(archive: *mut RawArchive) -> c_int;
    fn archive_read_support_format_cab(archive: *mut RawArchive) -> c_int;
    fn archive_read_support_format_cpio(archive: *mut RawArchive) -> c_int;
    fn archive_read_support_format_iso9660(archive: *mut RawArchive) -> c_int;
    fn archive_read_support_format_lha(archive: *mut RawArchive) -> c_int;
    fn archive_read_support_format_rar(archive: *mut RawArchive) -> c_int;
    fn archive_read_support_format_rar5(archive: *mut RawArchive) -> c_int;
    fn archive_read_support_format_raw(archive: *mut RawArchive) -> c_int;
    fn archive_read_support_format_tar(archive: *mut RawArchive) -> c_int;
    fn archive_read_support_format_warc(archive: *mut RawArchive) -> c_int;
    fn archive_read_support_format_xar(archive: *mut RawArchive) -> c_int;
    fn archive_read_support_format_zip(archive: *mut RawArchive) -> c_int;
    fn archive_read_add_passphrase(archive: *mut RawArchive, passphrase: *const c_char) -> c_int;
    fn archive_read_set_passphrase_callback(
        archive: *mut RawArchive,
        client_data: *mut c_void,
        callback: Option<PassphraseCallback>,
    ) -> c_int;
    fn archive_read_open_filenames(
        archive: *mut RawArchive,
        filenames: *const *const c_char,
        block_size: usize,
    ) -> c_int;
    fn archive_read_next_header(archive: *mut RawArchive, entry: *mut *mut RawEntry) -> c_int;
    fn archive_read_data_block(
        archive: *mut RawArchive,
        buffer: *mut *const c_void,
        size: *mut usize,
        offset: *mut i64,
    ) -> c_int;
    fn archive_error_string(archive: *mut RawArchive) -> *const c_char;
    fn archive_format(archive: *mut RawArchive) -> c_int;
    fn archive_filter_count(archive: *mut RawArchive) -> c_int;
    fn archive_filter_bytes(archive: *mut RawArchive, index: c_int) -> i64;
    fn archive_entry_pathname(entry: *mut RawEntry) -> *const c_char;
    fn archive_entry_pathname_utf8(entry: *mut RawEntry) -> *const c_char;
    fn archive_entry_size(entry: *mut RawEntry) -> i64;
    fn archive_entry_filetype(entry: *mut RawEntry) -> u16;
    fn archive_entry_perm(entry: *mut RawEntry) -> u16;
    fn archive_entry_mtime(entry: *mut RawEntry) -> i64;
    fn archive_entry_mtime_is_set(entry: *mut RawEntry) -> c_int;
    fn archive_entry_symlink(entry: *mut RawEntry) -> *const c_char;
    fn archive_entry_hardlink(entry: *mut RawEntry) -> *const c_char;
}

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

/// Sets the character environment to UTF-8 so libarchive can return Unicode names from 7z and RAR.
pub fn use_utf8_locale() {
    // SAFETY: both arguments are valid; the C string literal is NUL-terminated and static.
    unsafe {
        libc::setlocale(libc::LC_CTYPE, c"en_US.UTF-8".as_ptr());
    }
}

impl<'a> ArchiveReader<'a> {
    /// Opens an archive made of one or more volumes. Errors come back as libarchive's message text.
    pub fn open(
        volumes: &[PathBuf],
        known_password: Option<&str>,
        provider: PasswordProvider<'a>,
    ) -> Result<Self, String> {
        let names: Vec<CString> = volumes
            .iter()
            .map(|path| CString::new(path.as_os_str().as_bytes()).map_err(|_| "Invalid file path".to_string()))
            .collect::<Result<_, _>>()?;
        // libarchive expects a NULL-terminated array of file names.
        let mut pointers: Vec<*const c_char> = names.iter().map(|name| name.as_ptr()).collect();
        pointers.push(std::ptr::null());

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
            _passphrase: passphrase,
        };
        // SAFETY: `raw` is valid and `pointers` is NULL-terminated; `names` stays alive until the call returns.
        let code = unsafe { archive_read_open_filenames(raw, pointers.as_ptr(), READ_BLOCK_SIZE) };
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
                ARCHIVE_OK | ARCHIVE_WARN => return Ok(Some(unsafe { describe(entry) })),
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
        Err(self.last_error())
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
    }
}
