//! CI spike for the Windows build: links the static `libarchive` and prints the facts that decide the port.
//! Usage: `libarchive_probe` <aes.zip> <archive.7z> [more archives]. Runs on Windows only.

#[cfg(windows)]
mod probe {
    use std::ffi::{c_char, c_int, c_void, CStr};
    use std::process::exit;
    use std::ptr;

    const ARCHIVE_EOF: c_int = 1;
    const ARCHIVE_WARN: c_int = -20;
    const LC_CTYPE: c_int = 2;
    const BLOCK_SIZE: usize = 10240;
    const PASSPHRASE: &[u8] = b"geheim\0";

    extern "C" {
        fn setlocale(category: c_int, locale: *const c_char) -> *const c_char;
    }

    extern "C" {
        fn archive_version_details() -> *const c_char;
        fn archive_read_new() -> *mut c_void;
        fn archive_read_free(archive: *mut c_void) -> c_int;
        fn archive_read_support_filter_all(archive: *mut c_void) -> c_int;
        fn archive_read_support_format_zip(archive: *mut c_void) -> c_int;
        fn archive_read_support_format_7zip(archive: *mut c_void) -> c_int;
        fn archive_read_add_passphrase(archive: *mut c_void, passphrase: *const c_char) -> c_int;
        fn archive_read_open_filenames_w(
            archive: *mut c_void,
            filenames: *const *const u16,
            block_size: usize,
        ) -> c_int;
        fn archive_read_next_header(archive: *mut c_void, entry: *mut *mut c_void) -> c_int;
        fn archive_read_data_block(
            archive: *mut c_void,
            buffer: *mut *const c_void,
            size: *mut usize,
            offset: *mut i64,
        ) -> c_int;
        fn archive_entry_pathname(entry: *mut c_void) -> *const c_char;
        fn archive_error_string(archive: *mut c_void) -> *const c_char;
    }

    /// Ends the program with exit code 1 when a libarchive call returned a failure code.
    unsafe fn check(archive: *mut c_void, code: c_int, what: &str) {
        if code >= ARCHIVE_WARN {
            return;
        }
        let message = archive_error_string(archive);
        let text = if message.is_null() {
            "no error text".into()
        } else {
            CStr::from_ptr(message).to_string_lossy()
        };
        eprintln!("FAIL {what}: code {code}: {text}");
        exit(1);
    }

    /// Prints one entry name as hex bytes and as text.
    unsafe fn print_name(entry: *mut c_void) {
        let bytes = CStr::from_ptr(archive_entry_pathname(entry)).to_bytes();
        let hex: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        println!("  name bytes: {}", hex.join(" "));
        println!("  name text:  {}", String::from_utf8_lossy(bytes));
    }

    /// Reads every data block of the current entry so decryption and decompression really run.
    unsafe fn read_all_data(archive: *mut c_void) {
        loop {
            let mut buffer: *const c_void = ptr::null();
            let mut size = 0usize;
            let mut offset = 0i64;
            let code = archive_read_data_block(archive, &mut buffer, &mut size, &mut offset);
            if code == ARCHIVE_EOF {
                return;
            }
            check(archive, code, "archive_read_data_block");
        }
    }

    /// Opens one archive by its UTF-16 path and lists and reads all entries.
    unsafe fn probe_archive(path: &str) {
        println!("archive: {path}");
        let archive = archive_read_new();
        check(archive, archive_read_support_filter_all(archive), "support_filter_all");
        check(archive, archive_read_support_format_zip(archive), "support_format_zip");
        check(
            archive,
            archive_read_support_format_7zip(archive),
            "support_format_7zip",
        );
        check(
            archive,
            archive_read_add_passphrase(archive, PASSPHRASE.as_ptr().cast()),
            "add_passphrase",
        );
        let mut wide: Vec<u16> = path.encode_utf16().collect();
        wide.push(0);
        let names = [wide.as_ptr(), ptr::null()];
        check(
            archive,
            archive_read_open_filenames_w(archive, names.as_ptr(), BLOCK_SIZE),
            "open_filenames_w",
        );
        let mut entry: *mut c_void = ptr::null_mut();
        loop {
            let code = archive_read_next_header(archive, &mut entry);
            if code == ARCHIVE_EOF {
                break;
            }
            check(archive, code, "archive_read_next_header");
            print_name(entry);
            read_all_data(archive);
        }
        archive_read_free(archive);
    }

    /// Prints the version text, then probes every archive given on the command line.
    pub fn run() {
        unsafe {
            setlocale(LC_CTYPE, c".UTF-8".as_ptr());
            println!(
                "version: {}",
                CStr::from_ptr(archive_version_details()).to_string_lossy()
            );
            for path in std::env::args().skip(1) {
                probe_archive(&path);
            }
        }
    }
}

fn main() {
    #[cfg(windows)]
    probe::run();
}
