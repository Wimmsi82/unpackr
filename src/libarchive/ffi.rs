//! Raw libarchive declarations: constants, opaque handle types and the `extern "C"` block. Safe use lives in the parent module.

use std::ffi::{c_char, c_int, c_void};

// Return codes of libarchive's `ARCHIVE_*` macros (archive.h).
pub(super) const ARCHIVE_EOF: c_int = 1;
pub(super) const ARCHIVE_OK: c_int = 0;
pub(super) const ARCHIVE_RETRY: c_int = -10;
pub(super) const ARCHIVE_WARN: c_int = -20;
// `archive_format()` returns the format family in the upper bits and a variant in the lower ones.
pub(super) const FORMAT_BASE_MASK: c_int = 0x00ff_0000;
pub(super) const FORMAT_RAW: c_int = 0x9_0000;

/// Opaque handle for libarchive's `struct archive`.
#[repr(C)]
pub(super) struct RawArchive {
    _private: [u8; 0],
}

/// Opaque handle for libarchive's `struct archive_entry`.
#[repr(C)]
pub(super) struct RawEntry {
    _private: [u8; 0],
}

/// C callback that supplies a passphrase for an encrypted archive.
pub(super) type PassphraseCallback = unsafe extern "C" fn(*mut RawArchive, *mut c_void) -> *const c_char;
/// One of the `archive_read_support_format_*` registration functions.
pub(super) type SupportFunction = unsafe extern "C" fn(*mut RawArchive) -> c_int;

// Raw declarations for the system `libarchive.2.dylib` (macOS ships it in /usr/lib). Symbol names, argument
// types and return codes follow archive.h and archive_entry.h; the C semantics are documented in the
// libarchive man pages (archive_read(3), archive_entry(3)). Safe use lives in `ArchiveReader` in the parent module.
#[cfg_attr(target_os = "macos", link(name = "archive.2"))]
extern "C" {
    pub(super) fn archive_read_new() -> *mut RawArchive;
    pub(super) fn archive_read_free(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_read_support_filter_all(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_read_support_format_7zip(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_read_support_format_ar(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_read_support_format_cab(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_read_support_format_cpio(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_read_support_format_iso9660(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_read_support_format_lha(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_read_support_format_rar(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_read_support_format_rar5(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_read_support_format_raw(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_read_support_format_tar(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_read_support_format_warc(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_read_support_format_xar(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_read_support_format_zip(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_read_add_passphrase(archive: *mut RawArchive, passphrase: *const c_char) -> c_int;
    pub(super) fn archive_read_set_passphrase_callback(
        archive: *mut RawArchive,
        client_data: *mut c_void,
        callback: Option<PassphraseCallback>,
    ) -> c_int;
    #[cfg(not(windows))]
    pub(super) fn archive_read_open_filenames(
        archive: *mut RawArchive,
        filenames: *const *const c_char,
        block_size: usize,
    ) -> c_int;
    #[cfg(windows)]
    pub(super) fn archive_read_open_filenames_w(
        archive: *mut RawArchive,
        filenames: *const *const u16,
        block_size: usize,
    ) -> c_int;
    pub(super) fn archive_read_next_header(archive: *mut RawArchive, entry: *mut *mut RawEntry) -> c_int;
    pub(super) fn archive_read_data_block(
        archive: *mut RawArchive,
        buffer: *mut *const c_void,
        size: *mut usize,
        offset: *mut i64,
    ) -> c_int;
    pub(super) fn archive_error_string(archive: *mut RawArchive) -> *const c_char;
    pub(super) fn archive_format(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_filter_count(archive: *mut RawArchive) -> c_int;
    pub(super) fn archive_filter_bytes(archive: *mut RawArchive, index: c_int) -> i64;
    pub(super) fn archive_entry_pathname(entry: *mut RawEntry) -> *const c_char;
    pub(super) fn archive_entry_pathname_utf8(entry: *mut RawEntry) -> *const c_char;
    pub(super) fn archive_entry_size(entry: *mut RawEntry) -> i64;
    pub(super) fn archive_entry_filetype(entry: *mut RawEntry) -> u16;
    pub(super) fn archive_entry_perm(entry: *mut RawEntry) -> u16;
    pub(super) fn archive_entry_mtime(entry: *mut RawEntry) -> i64;
    pub(super) fn archive_entry_mtime_is_set(entry: *mut RawEntry) -> c_int;
    pub(super) fn archive_entry_symlink(entry: *mut RawEntry) -> *const c_char;
    pub(super) fn archive_entry_hardlink(entry: *mut RawEntry) -> *const c_char;
}
