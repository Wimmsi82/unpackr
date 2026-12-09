//! Character sets for file names: conversion via CoreFoundation and a simple detection with a confidence value.

use std::ffi::c_void;

/// CoreFoundation id for UTF-8.
pub const UTF8: u32 = 0x0800_0100;
/// CoreFoundation id for DOS Latin 1 (code page 850), typical for old Windows zips.
const DOS_LATIN1: u32 = 0x0410;
/// CoreFoundation id for Windows Latin 1 (code page 1252).
const WINDOWS_LATIN1: u32 = 0x0500;
/// Common special letters in German, French, Spanish and Italian file names.
const COMMON_LETTERS: &str = "äöüÄÖÜßéèêëàâáçñíìîïóòôúùûÉÈÀÇÑ";

/// Selectable character sets with their CoreFoundation ids.
pub const ENCODINGS: [(u32, &str); 18] = [
    (UTF8, "Unicode (UTF-8)"),
    (WINDOWS_LATIN1, "Western European (Windows Latin 1)"),
    (DOS_LATIN1, "Western European (DOS Latin 1)"),
    (0x0400, "Latin US (DOS)"),
    (0x0201, "Western European (ISO Latin 1)"),
    (0x0000, "Western European (Mac OS Roman)"),
    (0x0501, "Central European (Windows Latin 2)"),
    (0x0202, "Central European (ISO Latin 2)"),
    (0x0502, "Cyrillic (Windows)"),
    (0x0419, "Cyrillic (DOS)"),
    (0x0A02, "Cyrillic (KOI8-R)"),
    (0x0503, "Greek (Windows)"),
    (0x0504, "Turkish (Windows)"),
    (0x0A01, "Japanese (Shift JIS)"),
    (0x0920, "Japanese (EUC)"),
    (0x0632, "Chinese (GB 18030)"),
    (0x0A03, "Chinese Traditional (Big 5)"),
    (0x0940, "Korean (EUC)"),
];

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

/// Converts bytes in the given character set to text. `None` if the bytes are invalid there.
pub fn decode(bytes: &[u8], encoding: u32) -> Option<String> {
    if encoding == UTF8 {
        return std::str::from_utf8(bytes).ok().map(str::to_string);
    }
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

/// Detection result: guessed character set and confidence from 0 to 1.
pub struct Detection {
    pub encoding: u32,
    pub confidence: f32,
}

/// Guesses the character set of a file name.
/// Own heuristic, no statistics over large texts: valid UTF-8 counts as certain,
/// otherwise the set in which the special characters form common letters wins.
pub fn detect(bytes: &[u8]) -> Detection {
    if std::str::from_utf8(bytes).is_ok() {
        return Detection {
            encoding: UTF8,
            confidence: 1.0,
        };
    }
    let dos = letter_share(bytes, DOS_LATIN1);
    let windows = letter_share(bytes, WINDOWS_LATIN1);
    let (encoding, best, other) = if dos >= windows {
        (DOS_LATIN1, dos, windows)
    } else {
        (WINDOWS_LATIN1, windows, dos)
    };
    // If both sets yield a similar share of letters the pick is unsure, so confidence is halved and stays below the default 80 percent threshold, and the user decides.
    let confidence = if best - other < 0.5 { 0.5 * best } else { 0.9 * best };
    Detection { encoding, confidence }
}

/// Share of non-ASCII characters that are common special letters in the character set.
/// Returns 0 if the bytes do not decode or contain no non-ASCII characters.
// File names have a handful of characters, so f32 loses no precision here.
#[allow(clippy::cast_precision_loss)]
fn letter_share(bytes: &[u8], encoding: u32) -> f32 {
    let Some(text) = decode(bytes, encoding) else {
        return 0.0;
    };
    let special: Vec<char> = text.chars().filter(|character| !character.is_ascii()).collect();
    if special.is_empty() {
        return 0.0;
    }
    special
        .iter()
        .filter(|character| COMMON_LETTERS.contains(**character))
        .count() as f32
        / special.len() as f32
}

/// Display name of a character set, "Unknown" if it is not in [`ENCODINGS`].
pub fn label(encoding: u32) -> &'static str {
    ENCODINGS
        .iter()
        .find(|(id, _)| *id == encoding)
        .map_or("Unknown", |(_, name)| *name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pins that DOS Latin 1 umlauts are recognized with confidence of at least 0.8 and decode correctly.
    #[test]
    fn dos_umlauts_are_detected_with_high_confidence() {
        // "Übung.txt" in DOS Latin 1: Ü = 0x9A.
        let name = [0x9A, b'b', b'u', b'n', b'g', b'.', b't', b'x', b't'];
        let detection = detect(&name);
        assert_eq!(detection.encoding, DOS_LATIN1);
        assert!(detection.confidence >= 0.8);
        assert_eq!(decode(&name, detection.encoding).as_deref(), Some("Übung.txt"));
    }

    /// Pins that unrecognizable bytes stay below the 0.8 auto-accept threshold.
    #[test]
    fn unknown_bytes_stay_below_the_default_threshold() {
        // Shift-JIS bytes form common letters in neither of the two sets.
        assert!(detect(&[0x93, 0xFA, 0x96, 0x7B]).confidence < 0.8);
    }

    /// Pins that valid UTF-8 is detected with full confidence.
    #[test]
    fn utf8_is_certain() {
        assert_eq!(detect("Größe.txt".as_bytes()).confidence, 1.0);
    }
}
