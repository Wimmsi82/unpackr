//! The safety report of an extraction: what an archive tried to do and what Unpackr did about it,
//! plus the limit that detects archive bombs. Pure data and helpers, no I/O.

use std::path::{Component, Path};

// Real archives rarely expand beyond a few hundred times and rarely past a gigabyte unprompted. Both limits must
// be exceeded: a small archive that grows 1000x is harmless, and a 5 GB disk image at 2x is normal.
const BOMB_MIN_BYTES: u64 = 1024 * 1024 * 1024;
const BOMB_MAX_RATIO: u64 = 100;
// Even large source trees (a full Linux kernel checkout) stay below 100,000 entries. A million is far past
// that, while millions of empty files cost inodes and hours without ever tripping the byte limits.
const BOMB_MAX_ENTRIES: u64 = 1_000_000;
// After "Continue" the question returns each time the output grows by this factor again.
const BOMB_REASK_FACTOR: u64 = 10;
// Permission bits that make a file runnable (owner, group, other).
const EXECUTE_BITS: u32 = 0o111;
// File extensions Windows runs or that carry code into a program (scripts, installers, shortcuts).
#[cfg(windows)]
const EXECUTABLE_EXTENSIONS: [&str; 11] = [
    "exe", "com", "bat", "cmd", "scr", "msi", "ps1", "vbs", "js", "lnk", "pif",
];

/// What an archive tried to do. Counts only; the details would not fit a job row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SafetyReport {
    /// Entries seen in the archive, of every kind and including skipped ones.
    pub entries: u64,
    /// Entry names and hard link targets with `..` parts or a leading `/` that were forced inside the folder.
    pub rewritten_paths: u64,
    /// Symlinks that resolve outside the items this job created, or whose target text leaves them.
    pub outside_links: u64,
    /// Hard links refused by policy: the target is behind a symlink, is not a regular file, or leaves the archive.
    pub refused_links: u64,
    /// Regular files with any execute bit set.
    pub executables: u64,
    /// Device nodes, fifos and sockets, which are never written.
    pub special_skipped: u64,
    /// Symlinks that were not created because the platform build does not create them.
    pub skipped_symlinks: u64,
    /// Uncompressed bytes written.
    pub written_bytes: u64,
}

impl SafetyReport {
    /// Sum of the risk counters. Executables are informational and not part of it.
    pub fn findings(&self) -> u64 {
        self.rewritten_paths + self.outside_links + self.refused_links + self.special_skipped + self.skipped_symlinks
    }

    /// One short line for the job row, for example "12 items · 3 executables · nothing flagged".
    /// It names only what was checked: executables are informational and come before the verdict.
    pub fn summary(&self) -> String {
        let mut parts = vec![counted(self.entries, "item", "items")];
        if self.executables > 0 {
            parts.push(counted(self.executables, "executable", "executables"));
        }
        if self.findings() == 0 {
            parts.push("nothing flagged".to_string());
        }
        let notes = [
            (
                self.rewritten_paths,
                "path rewritten to stay inside",
                "paths rewritten to stay inside",
            ),
            (self.outside_links, "link points outside", "links point outside"),
            (self.refused_links, "hard link refused", "hard links refused"),
            (self.special_skipped, "special file skipped", "special files skipped"),
            (self.skipped_symlinks, "symlink skipped", "symlinks skipped"),
        ];
        for (count, singular, plural) in notes {
            if count > 0 {
                parts.push(counted(count, singular, plural));
            }
        }
        parts.join(" · ")
    }
}

/// When the output of an extraction counts as suspiciously large.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpansionLimit {
    /// The output must exceed this many bytes.
    pub min_bytes: u64,
    /// And exceed the archive size on disk by this factor.
    pub max_ratio: u64,
    /// More entries than this also count as a bomb, whatever their size.
    pub max_entries: u64,
}

/// What made an extraction look like an archive bomb.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpansionCause {
    /// The output grew far beyond the archive size.
    Size,
    /// The archive holds an unusual number of entries.
    Entries,
}

impl Default for ExpansionLimit {
    fn default() -> Self {
        ExpansionLimit {
            min_bytes: BOMB_MIN_BYTES,
            max_ratio: BOMB_MAX_RATIO,
            max_entries: BOMB_MAX_ENTRIES,
        }
    }
}

impl ExpansionLimit {
    /// True if `written` exceeds both the absolute and the relative limit for an archive of `archive` bytes.
    pub fn exceeded(&self, written: u64, archive: u64) -> bool {
        written > self.min_bytes && written > archive.saturating_mul(self.max_ratio)
    }

    /// True if the output has grown past the point where the user should be asked again, given the size
    /// `answered_at` at the last "Continue".
    pub fn regrown(written: u64, answered_at: u64) -> bool {
        written > answered_at.saturating_mul(BOMB_REASK_FACTOR)
    }
}

/// True if the decoded entry name has a `..` part or a leading `/`, so sanitizing changes where it lands.
#[cfg(not(windows))]
pub fn name_was_rewritten(raw_name: &str) -> bool {
    raw_name.starts_with('/') || raw_name.split('/').any(|part| part == "..")
}

/// True if cleaning the decoded entry name for Windows changes where it lands or what it is called.
#[cfg(windows)]
pub fn name_was_rewritten(raw_name: &str) -> bool {
    crate::win_names::was_rewritten(raw_name)
}

/// True if a symlink at `entry_relative` (below the extraction root) points to an absolute path or climbs
/// above the root via `..`. Only the text of the target is judged, nothing on disk is touched.
pub fn link_points_outside(entry_relative: &Path, target: &[u8]) -> bool {
    // Depth of the folder the link lives in; `..` steps back up from there.
    let mut depth = entry_relative.parent().map_or(0, |parent| parent.components().count());
    for component in Path::new(&*String::from_utf8_lossy(target)).components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::ParentDir if depth == 0 => return true,
            Component::ParentDir => depth -= 1,
            Component::RootDir | Component::Prefix(_) => return true,
            Component::CurDir => {}
        }
    }
    false
}

/// True if any execute bit is set in the archive's permission bits. The name is unused here.
#[cfg(not(windows))]
pub fn is_executable(permissions: u32, _name: &str) -> bool {
    permissions & EXECUTE_BITS != 0
}

/// True if the archive's permission bits or the file extension make the file runnable on Windows.
/// Zip files made on Windows carry no permission bits, so the extension decides there.
#[cfg(windows)]
pub fn is_executable(permissions: u32, name: &str) -> bool {
    let runnable_extension = Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            EXECUTABLE_EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(extension))
        });
    permissions & EXECUTE_BITS != 0 || runnable_extension
}

/// Size in the units Finder uses (powers of 1000), one decimal from MB upwards: "3 MB", "1.2 GB".
#[allow(clippy::cast_precision_loss)] // display only; f64 is exact far beyond any archive size
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    // 999.5 and up would print as "1000" after rounding, so it already belongs to the next unit.
    while value >= 999.5 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit < 2 || value >= 100.0 {
        return format!("{value:.0} {}", UNITS[unit]);
    }
    // "3 MB" would look odd next to "1.2 GB", so a whole number loses its decimal.
    let text = format!("{value:.1}");
    format!("{} {}", text.trim_end_matches(".0"), UNITS[unit])
}

/// "1 item" or "12 items", with thousands separators.
fn counted(count: u64, singular: &str, plural: &str) -> String {
    let word = if count == 1 { singular } else { plural };
    format!("{} {word}", group_digits(count))
}

/// Writes a number with commas between the thousands: 1204 becomes "1,204".
fn group_digits(number: u64) -> String {
    let digits = number.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rewritten names: `..` parts and a leading slash, but not harmless dots.
    #[test]
    fn rewritten_names_are_recognized() {
        assert!(name_was_rewritten("../evil.txt"));
        assert!(name_was_rewritten("a/../../b"));
        assert!(name_was_rewritten("/etc/passwd"));
        assert!(!name_was_rewritten("a/b.txt"));
        assert!(!name_was_rewritten("./a/b..c/..d"));
    }

    /// Link targets: absolute and climbing ones count, targets that stay inside do not.
    #[test]
    fn outside_links_are_recognized() {
        let at = |entry: &str, target: &str| link_points_outside(Path::new(entry), target.as_bytes());
        assert!(at("link", "/etc/passwd"));
        assert!(at("link", "../x"));
        assert!(at("a/link", "../../x"));
        assert!(at("a/link", "b/../../../x"));
        assert!(!at("link", "x/y"));
        assert!(!at("a/link", "../x"));
        assert!(!at("a/b/link", "../../x"));
        assert!(!at("link", "./x"));
        assert!(!at("link", ""));
    }

    /// The limit needs both conditions at once.
    #[test]
    fn expansion_limit_needs_both_conditions() {
        let limit = ExpansionLimit {
            min_bytes: 1000,
            max_ratio: 10,
            ..ExpansionLimit::default()
        };
        assert!(limit.exceeded(2000, 100));
        assert!(!limit.exceeded(2000, 500), "ratio is only 4x");
        assert!(!limit.exceeded(900, 1), "below the absolute limit");
        assert!(!ExpansionLimit::default().exceeded(1024 * 1024 * 1024, 1));
        assert!(ExpansionLimit::regrown(1001, 100));
        assert!(!ExpansionLimit::regrown(1000, 100));
    }

    /// Findings ignore executables and the summary reads naturally.
    #[test]
    fn summary_is_short_and_grammatical() {
        let clean = SafetyReport {
            entries: 1204,
            ..SafetyReport::default()
        };
        assert_eq!(clean.findings(), 0);
        assert_eq!(clean.summary(), "1,204 items · nothing flagged");
        let mixed = SafetyReport {
            entries: 12,
            rewritten_paths: 2,
            outside_links: 1,
            executables: 3,
            ..SafetyReport::default()
        };
        assert_eq!(mixed.findings(), 3);
        assert_eq!(
            mixed.summary(),
            "12 items · 3 executables · 2 paths rewritten to stay inside · 1 link points outside"
        );
        let single = SafetyReport {
            entries: 1,
            special_skipped: 1,
            executables: 1,
            ..SafetyReport::default()
        };
        assert_eq!(single.summary(), "1 item · 1 executable · 1 special file skipped");
        let clean_tools = SafetyReport {
            entries: 12,
            executables: 3,
            ..SafetyReport::default()
        };
        assert_eq!(clean_tools.summary(), "12 items · 3 executables · nothing flagged");
        let refused = SafetyReport {
            entries: 3,
            rewritten_paths: 1,
            refused_links: 2,
            ..SafetyReport::default()
        };
        assert_eq!(
            refused.summary(),
            "3 items · 1 path rewritten to stay inside · 2 hard links refused"
        );
    }

    /// Sizes read like Finder's: whole numbers for small units, one decimal for GB.
    #[test]
    fn sizes_are_human_readable() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(999), "999 B");
        assert_eq!(human_size(999_499), "999 KB");
        assert_eq!(human_size(999_999), "1 MB");
        assert_eq!(human_size(999_999_999), "1 GB");
        assert_eq!(human_size(3_000_000), "3 MB");
        assert_eq!(human_size(1_200_000_000), "1.2 GB");
        assert_eq!(human_size(250_000_000_000), "250 GB");
    }
}
