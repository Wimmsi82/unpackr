//! Windows-safe file names: turns archive entry names into parts that Windows accepts and cannot misread.
//! Pure functions without I/O, compiled and tested on every system, used only on Windows.

/// Device names that Windows reserves in every folder, with or without extension.
const RESERVED_NAMES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

/// Cleans one name part. `None` if nothing is left, which covers `.`, `..`, `...` and `.. `.
pub fn clean_part(part: &str) -> Option<String> {
    // Windows strips trailing dots and spaces on its own; doing it here keeps `..` from surviving as a name.
    let trimmed = part.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        return None;
    }
    let mut cleaned: String = trimmed.chars().map(replace_forbidden).collect();
    // `NUL.txt` and `NUL .txt` still open the device, so the reserved stem is judged before the first dot.
    let stem = cleaned.split('.').next().unwrap_or_default().trim_end_matches(' ');
    if is_reserved(stem) {
        cleaned.insert(0, '_');
    }
    Some(cleaned)
}

/// Splits a name at `/` and `\` and cleans every part. Parts that end up empty are dropped.
/// `:` is replaced as well, so drive letters (`C:`) and alternate data streams (`file:stream`) cannot survive.
pub fn clean_parts(name: &str) -> Vec<String> {
    name.split(['/', '\\']).filter_map(clean_part).collect()
}

/// True if cleaning changes where the entry lands or what it is called, so the user is told about it.
/// A plain `.` part and empty parts (from `a//b`) are not a rewrite.
pub fn was_rewritten(name: &str) -> bool {
    if name.starts_with(['/', '\\']) {
        return true;
    }
    name.split(['/', '\\'])
        .filter(|part| !matches!(*part, "" | "."))
        .any(|part| clean_part(part).as_deref() != Some(part))
}

/// Control characters and the characters Windows forbids in a name become `_`.
fn replace_forbidden(character: char) -> char {
    if character < ' ' || matches!(character, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
        '_'
    } else {
        character
    }
}

/// True if the stem is a reserved device name (any case): `CON`, `NUL`, `COM0` to `COM9`, `LPT¹` and so on.
fn is_reserved(stem: &str) -> bool {
    if RESERVED_NAMES.iter().any(|name| stem.eq_ignore_ascii_case(name)) {
        return true;
    }
    // `get` returns `None` inside a multi-byte character, which can never be a device prefix.
    let Some(prefix) = stem.get(..3) else {
        return false;
    };
    if !(prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT")) {
        return false;
    }
    let mut rest = stem[3..].chars();
    // The superscript digits count as well: Windows treats `COM¹` like `COM1`.
    matches!((rest.next(), rest.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Splits a stored name into its cleaned parts, as owned strings for easy comparison.
    fn parts(name: &str) -> Vec<String> {
        clean_parts(name)
    }

    /// Pins that parent steps and backslashes are dropped.
    #[test]
    fn parent_steps_and_backslashes_are_dropped() {
        assert_eq!(parts("..\\..\\evil.txt"), ["evil.txt"]);
    }

    /// Pins that drive letter with path loses its colon.
    #[test]
    fn drive_letter_with_path_loses_its_colon() {
        assert_eq!(parts("C:\\Windows\\x"), ["C_", "Windows", "x"]);
    }

    /// Pins that drive relative name stays one part.
    #[test]
    fn drive_relative_name_stays_one_part() {
        assert_eq!(parts("C:evil"), ["C_evil"]);
    }

    /// Pins that unc prefix is dropped.
    #[test]
    fn unc_prefix_is_dropped() {
        assert_eq!(parts("\\\\server\\share\\x"), ["server", "share", "x"]);
    }

    /// Pins that extended length prefix is neutralised.
    #[test]
    fn extended_length_prefix_is_neutralised() {
        assert_eq!(parts("\\\\?\\C:\\x"), ["_", "C_", "x"]);
    }

    /// Pins that dot dot space part is dropped.
    #[test]
    fn dot_dot_space_part_is_dropped() {
        assert_eq!(parts("a/.. /b"), ["a", "b"]);
    }

    /// Pins that trailing dots and spaces are removed.
    #[test]
    fn trailing_dots_and_spaces_are_removed() {
        assert_eq!(parts("dir./file. "), ["dir", "file"]);
    }

    /// Pins that alternate data stream becomes plain name.
    #[test]
    fn alternate_data_stream_becomes_plain_name() {
        assert_eq!(parts("notes.txt:hidden"), ["notes.txt_hidden"]);
    }

    /// Pins that reserved device names get a prefix.
    #[test]
    fn reserved_device_names_get_a_prefix() {
        assert_eq!(parts("NUL"), ["_NUL"]);
        assert_eq!(parts("nul.txt"), ["_nul.txt"]);
        assert_eq!(parts("NUL .txt"), ["_NUL .txt"]);
        assert_eq!(parts("COM1"), ["_COM1"]);
        assert_eq!(parts("LPT¹.log"), ["_LPT¹.log"]);
    }

    /// Pins that similar names stay unchanged.
    #[test]
    fn similar_names_stay_unchanged() {
        assert_eq!(parts("CONSOLE.txt"), ["CONSOLE.txt"]);
        assert_eq!(parts(".hidden"), [".hidden"]);
    }

    /// Pins that forbidden characters become underscores.
    #[test]
    fn forbidden_characters_become_underscores() {
        assert_eq!(parts("a<b>|c?*\""), ["a_b__c___"]);
    }

    /// Pins that was rewritten judges only real changes.
    #[test]
    fn was_rewritten_judges_only_real_changes() {
        assert!(!was_rewritten("ordner\\datei.txt"));
        assert!(was_rewritten("a/../b"));
        assert!(was_rewritten("NUL"));
    }

    /// Pins that was rewritten flags leading separators.
    #[test]
    fn was_rewritten_flags_leading_separators() {
        assert!(was_rewritten("/etc/passwd"));
        assert!(was_rewritten("\\\\server\\share"));
        assert!(!was_rewritten("./a/b..c/..d"));
    }

    /// Pins that control characters are replaced.
    #[test]
    fn control_characters_are_replaced() {
        assert_eq!(parts("a\u{1}b\tc"), ["a_b_c"]);
    }

    /// Pins that more device names are caught.
    #[test]
    fn more_device_names_are_caught() {
        for name in [
            "CON", "prn", "Aux", "CONIN$", "conout$", "COM0", "com9", "LPT0", "lpt²", "COM³",
        ] {
            assert_eq!(parts(name), [format!("_{name}")], "{name}");
        }
        for name in ["COM10", "COMX", "LPT", "CONIN", "ÄÖÜ", "co"] {
            assert_eq!(parts(name), [name], "{name}");
        }
    }

    /// Pins that only dots and spaces leave nothing.
    #[test]
    fn only_dots_and_spaces_leave_nothing() {
        for name in [".", "..", "...", ".. ", " ", ""] {
            assert_eq!(clean_part(name), None, "{name:?}");
        }
    }
}
