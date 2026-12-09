//! Zeichensätze für Dateinamen: Umwandlung über CoreFoundation und eine einfache Erkennung mit Konfidenzwert.

use std::ffi::c_void;

/// CoreFoundation-Kennung für UTF-8.
pub const UTF8: u32 = 0x0800_0100;
const DOS_LATIN1: u32 = 0x0410;
const WINDOWS_LATIN1: u32 = 0x0500;
// Häufige Sonderbuchstaben in deutschen, französischen, spanischen und italienischen Dateinamen.
const COMMON_LETTERS: &str = "äöüÄÖÜßéèêëàâáçñíìîïóòôúùûÉÈÀÇÑ";

/// Wählbare Zeichensätze mit ihrer CoreFoundation-Kennung.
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

/// Wandelt Bytes im angegebenen Zeichensatz in Text. `None`, wenn die Bytes dort ungültig sind.
pub fn decode(bytes: &[u8], encoding: u32) -> Option<String> {
    if encoding == UTF8 {
        return std::str::from_utf8(bytes).ok().map(str::to_string);
    }
    unsafe {
        let string = CFStringCreateWithBytes(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize, encoding, 0);
        if string.is_null() {
            return None;
        }
        let range = CFRange { location: 0, length: CFStringGetLength(string) };
        // Ein UTF-16-Zeichen braucht in UTF-8 höchstens drei Bytes.
        let mut buffer = vec![0u8; range.length as usize * 3 + 1];
        let mut used: isize = 0;
        CFStringGetBytes(string, range, UTF8, b'?', 0, buffer.as_mut_ptr(), buffer.len() as isize, &mut used);
        CFRelease(string);
        buffer.truncate(used as usize);
        String::from_utf8(buffer).ok()
    }
}

/// Ergebnis der Erkennung: vermuteter Zeichensatz und Konfidenz von 0 bis 1.
pub struct Detection {
    pub encoding: u32,
    pub confidence: f32,
}

/// Schätzt den Zeichensatz eines Dateinamens.
/// Eigene Heuristik, keine Statistik über große Textmengen:
/// gültiges UTF-8 gilt als sicher, sonst gewinnt der Zeichensatz, in dem die Sonderzeichen häufige Buchstaben ergeben.
pub fn detect(bytes: &[u8]) -> Detection {
    if std::str::from_utf8(bytes).is_ok() {
        return Detection { encoding: UTF8, confidence: 1.0 };
    }
    let dos = letter_share(bytes, DOS_LATIN1);
    let windows = letter_share(bytes, WINDOWS_LATIN1);
    let (encoding, best, other) = if dos >= windows { (DOS_LATIN1, dos, windows) } else { (WINDOWS_LATIN1, windows, dos) };
    // Ergeben beide Zeichensätze ähnlich viele Buchstaben, ist die Wahl unsicher und der Nutzer soll entscheiden.
    let confidence = if best - other < 0.5 { 0.5 * best } else { 0.9 * best };
    Detection { encoding, confidence }
}

/// Anteil der Nicht-ASCII-Zeichen, die im Zeichensatz häufige Sonderbuchstaben sind.
fn letter_share(bytes: &[u8], encoding: u32) -> f32 {
    let Some(text) = decode(bytes, encoding) else {
        return 0.0;
    };
    let special: Vec<char> = text.chars().filter(|character| !character.is_ascii()).collect();
    if special.is_empty() {
        return 0.0;
    }
    special.iter().filter(|character| COMMON_LETTERS.contains(**character)).count() as f32 / special.len() as f32
}

/// Anzeigename eines Zeichensatzes.
pub fn label(encoding: u32) -> &'static str {
    ENCODINGS.iter().find(|(id, _)| *id == encoding).map(|(_, name)| *name).unwrap_or("Unknown")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dos_umlauts_are_detected_with_high_confidence() {
        // "Übung.txt" in DOS Latin 1: Ü = 0x9A.
        let name = [0x9A, b'b', b'u', b'n', b'g', b'.', b't', b'x', b't'];
        let detection = detect(&name);
        assert_eq!(detection.encoding, DOS_LATIN1);
        assert!(detection.confidence >= 0.8);
        assert_eq!(decode(&name, detection.encoding).as_deref(), Some("Übung.txt"));
    }

    #[test]
    fn unknown_bytes_stay_below_the_default_threshold() {
        // Shift-JIS-Bytes ergeben in keinem der beiden Zeichensätze häufige Buchstaben.
        assert!(detect(&[0x93, 0xFA, 0x96, 0x7B]).confidence < 0.8);
    }

    #[test]
    fn utf8_is_certain() {
        assert_eq!(detect("Größe.txt".as_bytes()).confidence, 1.0);
    }
}
