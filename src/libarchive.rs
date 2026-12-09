//! Dünne, sichere Hülle um die Archiv-Bibliothek von macOS (libarchive).
//! Sie liest Kopfdaten und Inhalte, das Schreiben auf die Platte passiert in `unpacker.rs`.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

const ARCHIVE_EOF: c_int = 1;
const ARCHIVE_OK: c_int = 0;
const ARCHIVE_RETRY: c_int = -10;
const ARCHIVE_WARN: c_int = -20;
const FORMAT_BASE_MASK: c_int = 0xff0000;
const FORMAT_RAW: c_int = 0x90000;
const FILE_TYPE_MASK: u16 = 0o170000;
const TYPE_REGULAR: u16 = 0o100000;
const TYPE_DIRECTORY: u16 = 0o040000;
const TYPE_SYMLINK: u16 = 0o120000;
// Größere Leseblöcke sparen Systemaufrufe beim Lesen des Archivs. 1 MB brachte im Messlauf den größten Teil.
const READ_BLOCK_SIZE: usize = 1024 * 1024;
// libarchive bittet bei kurzzeitigen Lesefehlern um Wiederholung. Ohne Grenze hinge ein defektes Archiv ewig.
const MAX_RETRIES: usize = 8;

#[repr(C)]
struct RawArchive {
    _private: [u8; 0],
}

#[repr(C)]
struct RawEntry {
    _private: [u8; 0],
}

type PassphraseCallback = unsafe extern "C" fn(*mut RawArchive, *mut c_void) -> *const c_char;
type SupportFunction = unsafe extern "C" fn(*mut RawArchive) -> c_int;

#[link(name = "archive.2")]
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

// Ohne mtree und "empty": beide würden Textdateien und leere Dateien als Archiv durchgehen lassen.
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

/// Art eines Archiv-Eintrags.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EntryKind {
    File,
    Directory,
    Symlink,
    Hardlink,
    Other,
}

/// Kopfdaten eines Eintrags. Namen bleiben roh, weil der Zeichensatz erst später feststeht.
pub struct EntryInfo {
    pub raw_path: Vec<u8>,
    pub kind: EntryKind,
    pub permissions: u32,
    pub modified: Option<i64>,
    pub link_target: Option<Vec<u8>>,
}

/// Ergebnis von `next_block`: Daten oder Ende des Eintrags mit der vollen Länge der Datei.
pub enum Block<'a> {
    Data(DataBlock<'a>),
    End(u64),
}

/// Ein Stück Inhalt und seine Position in der Zieldatei.
pub struct DataBlock<'a> {
    pub bytes: &'a [u8],
    pub offset: u64,
}

/// Liefert ein Passwort oder `None`, wenn der Nutzer abbricht.
pub type PasswordProvider<'a> = Box<dyn FnMut() -> Option<String> + 'a>;

struct PassphraseState<'a> {
    provider: PasswordProvider<'a>,
    current: Option<CString>,
}

/// Ein geöffnetes Archiv. Einträge kommen der Reihe nach über `next_entry`.
pub struct ArchiveReader<'a> {
    raw: *mut RawArchive,
    // libarchive hält einen Zeiger auf diesen Zustand, deshalb lebt er so lange wie das Archiv.
    _passphrase: Box<PassphraseState<'a>>,
}

unsafe extern "C" fn passphrase_trampoline(_archive: *mut RawArchive, client_data: *mut c_void) -> *const c_char {
    let state = &mut *(client_data as *mut PassphraseState);
    let Some(text) = (state.provider)() else {
        return std::ptr::null();
    };
    match CString::new(text) {
        Ok(passphrase) => state.current.insert(passphrase).as_ptr(),
        Err(_) => std::ptr::null(),
    }
}

/// Stellt die Zeichen-Umgebung auf UTF-8, damit libarchive Unicode-Namen aus 7z und RAR liefern kann.
pub fn use_utf8_locale() {
    unsafe {
        libc::setlocale(libc::LC_CTYPE, c"en_US.UTF-8".as_ptr());
    }
}

impl<'a> ArchiveReader<'a> {
    /// Öffnet ein Archiv aus einem oder mehreren Teilen. Fehler kommen als Text von libarchive.
    pub fn open(
        volumes: &[PathBuf],
        known_password: Option<&str>,
        provider: PasswordProvider<'a>,
    ) -> Result<Self, String> {
        let names: Vec<CString> = volumes
            .iter()
            .map(|path| CString::new(path.as_os_str().as_bytes()).map_err(|_| "Invalid file path".to_string()))
            .collect::<Result<_, _>>()?;
        let mut pointers: Vec<*const c_char> = names.iter().map(|name| name.as_ptr()).collect();
        pointers.push(std::ptr::null());

        let raw = unsafe { archive_read_new() };
        if raw.is_null() {
            return Err("Not enough memory".to_string());
        }
        let mut passphrase = Box::new(PassphraseState { provider, current: None });
        unsafe {
            archive_read_support_filter_all(raw);
            for support in FORMATS {
                support(raw);
            }
            if let Some(password) = known_password.and_then(|text| CString::new(text).ok()) {
                archive_read_add_passphrase(raw, password.as_ptr());
            }
            let state: *mut PassphraseState = &mut *passphrase;
            archive_read_set_passphrase_callback(raw, state as *mut c_void, Some(passphrase_trampoline));
        }
        let reader = ArchiveReader { raw, _passphrase: passphrase };
        let code = unsafe { archive_read_open_filenames(raw, pointers.as_ptr(), READ_BLOCK_SIZE) };
        if code != ARCHIVE_OK && code != ARCHIVE_WARN {
            return Err(reader.last_error());
        }
        Ok(reader)
    }

    /// Nächster Eintrag, `None` am Ende des Archivs.
    pub fn next_entry(&mut self) -> Result<Option<EntryInfo>, String> {
        let mut entry: *mut RawEntry = std::ptr::null_mut();
        for _ in 0..MAX_RETRIES {
            match unsafe { archive_read_next_header(self.raw, &mut entry) } {
                ARCHIVE_EOF => return Ok(None),
                ARCHIVE_RETRY => continue,
                ARCHIVE_OK | ARCHIVE_WARN => return Ok(Some(unsafe { describe(entry) })),
                _ => return Err(self.last_error()),
            }
        }
        Err(self.last_error())
    }

    /// Nächster Datenblock des aktuellen Eintrags, ohne Kopie: der Block gehört libarchive und gilt bis zum
    /// nächsten Aufruf. Lücken vor einem Block sind Nullen (dünn besetzte Dateien).
    pub fn next_block(&mut self) -> Result<Block<'_>, String> {
        let mut buffer: *const c_void = std::ptr::null();
        let mut size = 0usize;
        let mut offset = 0i64;
        for _ in 0..MAX_RETRIES {
            let code = unsafe { archive_read_data_block(self.raw, &mut buffer, &mut size, &mut offset) };
            // Das Ende einer Datei mit Lücke am Schluss steht nur im Offset, der mit EOF kommt.
            let position = u64::try_from(offset).map_err(|_| "Invalid position in archive".to_string());
            match code {
                ARCHIVE_EOF => return Ok(Block::End(position?)),
                ARCHIVE_RETRY => continue,
                // Warnungen beim Datenlesen (zum Beispiel abgeschnittene Einträge) gelten als Fehler, wie bei archive_read_data.
                ARCHIVE_OK => {
                    if buffer.is_null() && size > 0 {
                        return Err("Data block without content".to_string());
                    }
                    let bytes = if size == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(buffer as *const u8, size) } };
                    return Ok(Block::Data(DataBlock { bytes, offset: position? }));
                }
                _ => break,
            }
        }
        Err(self.last_error())
    }

    /// Wahr, wenn libarchive kein Archivformat erkannt hat und die Datei nur durchreicht.
    pub fn is_raw(&self) -> bool {
        unsafe { archive_format(self.raw) & FORMAT_BASE_MASK == FORMAT_RAW }
    }

    /// Wahr, wenn die Datei komprimiert ist (gzip, bzip2, xz und ähnliche).
    pub fn is_compressed(&self) -> bool {
        // Der letzte Filter ist immer die Datei selbst, erst ab zwei Filtern liegt Kompression vor.
        unsafe { archive_filter_count(self.raw) > 1 }
    }

    /// Bisher aus den Archivdateien gelesene Bytes, Grundlage für den Fortschritt.
    pub fn consumed_bytes(&self) -> u64 {
        unsafe { archive_filter_bytes(self.raw, -1).max(0) as u64 }
    }

    fn last_error(&self) -> String {
        let text = unsafe { archive_error_string(self.raw) };
        if text.is_null() {
            return "Unknown error".to_string();
        }
        unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned()
    }
}

impl Drop for ArchiveReader<'_> {
    fn drop(&mut self) {
        unsafe {
            archive_read_free(self.raw);
        }
    }
}

unsafe fn bytes_of(text: *const c_char) -> Option<Vec<u8>> {
    if text.is_null() {
        return None;
    }
    Some(CStr::from_ptr(text).to_bytes().to_vec())
}

unsafe fn describe(entry: *mut RawEntry) -> EntryInfo {
    let raw_path = bytes_of(archive_entry_pathname(entry))
        .or_else(|| bytes_of(archive_entry_pathname_utf8(entry)))
        .unwrap_or_default();
    let hardlink = bytes_of(archive_entry_hardlink(entry));
    let kind = match archive_entry_filetype(entry) & FILE_TYPE_MASK {
        _ if hardlink.is_some() => EntryKind::Hardlink,
        TYPE_REGULAR => EntryKind::File,
        TYPE_DIRECTORY => EntryKind::Directory,
        TYPE_SYMLINK => EntryKind::Symlink,
        // Manche Formate (zum Beispiel rohe Datenströme) setzen keinen Typ. Hat der Eintrag Inhalt, ist er eine Datei.
        0 if archive_entry_size(entry) >= 0 => EntryKind::File,
        _ => EntryKind::Other,
    };
    let link_target = hardlink.or_else(|| bytes_of(archive_entry_symlink(entry)));
    let modified = (archive_entry_mtime_is_set(entry) != 0).then(|| archive_entry_mtime(entry));
    EntryInfo { raw_path, kind, permissions: archive_entry_perm(entry) as u32, modified, link_target }
}
