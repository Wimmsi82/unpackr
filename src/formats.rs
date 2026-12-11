//! Format list and rules for archive names and multi-volume archives.

use std::path::{Path, PathBuf};

/// An archive format with its file extensions. `supported` says whether Unpackr can extract it.
pub struct Format {
    pub name: &'static str,
    pub extensions: &'static [&'static str],
    pub supported: bool,
}

/// Builds a [`Format`] entry; `const` so [`FORMATS`] can be a constant table.
const fn format(name: &'static str, extensions: &'static [&'static str], supported: bool) -> Format {
    Format {
        name,
        extensions,
        supported,
    }
}

/// Common archive formats, trimmed of pure duplicates. Unsupported ones are listed so the UI can say so.
pub const FORMATS: [Format; 44] = [
    format("Zip Archive", &["zip", "zipx", "jar", "cbz"], true),
    format("RAR Archive", &["rar", "r00", "cbr"], true),
    format("7-Zip Archive", &["7z"], true),
    format("Tar Archive", &["tar", "gtar", "pax"], true),
    format("Gzip File", &["gz", "gzip", "tgz", "tar-gz"], true),
    format("Bzip2 File", &["bz2", "bzip2", "bz", "tbz2", "tbz"], true),
    format("XZ File", &["xz", "txz"], true),
    format("LZMA File", &["lzma"], true),
    format("Unix Compress File", &["z", "taz", "tar-z"], true),
    format("LhA Archive", &["lha", "lzh"], true),
    format("CAB Archive", &["cab"], true),
    format("ISO Disk Image", &["iso"], true),
    // The Windows build links libarchive without libxml2, so it cannot read XAR.
    format("XAR Archive", &["xar", "xip", "pkg"], cfg!(not(windows))),
    format("CPIO Archive", &["cpio", "cpgz"], true),
    format("Linux RPM Archive", &["rpm"], true),
    format("Deb Archive", &["deb"], true),
    format("Ar Archive", &["a"], true),
    format("WARC Web Archive", &["warc"], true),
    format("Split File", &["001", "002"], true),
    format("Self-Extracting Windows Archive", &["exe"], true),
    format("StuffIt Archive", &["sit", "sitx", "sea"], false),
    format("BinHex File", &["hqx"], false),
    format("MacBinary File", &["bin", "macbin"], false),
    format("AppleSingle File", &["as"], false),
    format("ACE Archive", &["ace"], false),
    format("ARJ Archive", &["arj"], false),
    format("ARC Archive", &["arc", "pak", "spk"], false),
    format("ZOO Archive", &["zoo"], false),
    format("LBR Archive", &["lbr", "lqr", "lzr"], false),
    format("PMA Archive", &["pma"], false),
    format("HA Archive", &["ha"], false),
    format("ALZip Archive", &["alz"], false),
    format("DiskDoubler Archive", &["dd"], false),
    format("Compact Pro Archive", &["cpt"], false),
    format("PackIt Archive", &["pit"], false),
    format("Now Compress Archive", &["now"], false),
    format("Microsoft MSI Installer", &["msi"], false),
    format("CDI, NRG and MDF Disk Image", &["cdi", "nrg", "mdf"], false),
    format("Amiga Disk File", &["adf", "adz", "dms"], false),
    format("Amiga LZX and LhF Archive", &["lzx", "f"], false),
    format("Amiga Disk Archives", &["dcs", "pkd", "xms", "zom"], false),
    format("Amiga PowerPacker File", &["pp"], false),
    format("NSA and SAR Archive", &["nsa", "sar"], false),
    format("Nintendo DS ROM, SWF and PDF", &["nds", "swf", "pdf"], false),
];

/// Double extensions that only express a compression layer over a tar archive.
const TAR_WRAPPERS: [&str; 8] = [
    ".tar.gz",
    ".tar.bz2",
    ".tar.xz",
    ".tar.z",
    ".tar.lzma",
    ".tar.bz",
    ".tar.zst",
    ".tar.lz",
];

/// File name of the path as a lossy string, empty if there is none.
fn file_name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Splits `name.part03.rar` into ("name", 3). `None` if the name does not follow this pattern.
fn split_rar_part(name: &str) -> Option<(&str, u32)> {
    let stem = name.get(..name.len().checked_sub(4)?)?;
    if !name[stem.len()..].eq_ignore_ascii_case(".rar") {
        return None;
    }
    let dot = stem.rfind('.')?;
    let part = &stem[dot + 1..];
    let digits = part.get(4..)?;
    if !part[..4].eq_ignore_ascii_case("part") || digits.is_empty() {
        return None;
    }
    Some((&stem[..dot], digits.parse().ok()?))
}

/// Splits `name.7z.001` into ("name.7z", 1). `None` unless the extension is exactly three digits.
fn split_numbered_part(name: &str) -> Option<(&str, u32)> {
    let dot = name.rfind('.')?;
    let digits = &name[dot + 1..];
    if digits.len() != 3 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((&name[..dot], digits.parse().ok()?))
}

/// Name for the folder or file created from the archive: the file name without its archive extension.
/// Falls back to "Archive" if nothing is left.
#[cfg(not(windows))]
pub fn archive_base_name(path: &Path) -> String {
    raw_archive_base_name(path)
}

/// Same as the macOS version, but the result also passes the Windows name rules. `unpacker/split.rs` and
/// `extract.rs` use it without `sanitize`: `NUL.001` would otherwise become the device `NUL`, and an
/// argument like `x.txt:s.001` an alternate data stream.
#[cfg(windows)]
pub fn archive_base_name(path: &Path) -> String {
    crate::win_names::clean_part(&raw_archive_base_name(path)).unwrap_or_else(|| "Archive".to_string())
}

/// The base name before any platform hardening; "Archive" if nothing is left.
fn raw_archive_base_name(path: &Path) -> String {
    let name = file_name_of(path);
    let lower = name.to_lowercase();
    let base = if let Some((stem, _)) = split_rar_part(&name) {
        stem
    } else if let Some(wrapper) = TAR_WRAPPERS.iter().find(|wrapper| lower.ends_with(**wrapper)) {
        &name[..name.len() - wrapper.len()]
    } else if let Some((stem, _)) = split_numbered_part(&name) {
        // "film.7z.001" becomes "film", "video.mp4.001" becomes "video.mp4".
        match stem.rfind('.') {
            Some(dot) if is_archive_extension(&stem[dot + 1..]) => &stem[..dot],
            _ => stem,
        }
    } else {
        match name.rfind('.') {
            Some(dot) if dot > 0 => &name[..dot],
            _ => name.as_str(),
        }
    };
    if base.is_empty() {
        "Archive".to_string()
    } else {
        base.to_string()
    }
}

/// True if the extension (any case) belongs to a known archive format.
fn is_archive_extension(extension: &str) -> bool {
    let lower = extension.to_lowercase();
    FORMATS.iter().any(|format| format.extensions.contains(&lower.as_str()))
}

/// Collects consecutive volumes starting at `first`, as long as the files exist.
// Bounded in practice: `take_while` stops at the first missing volume.
#[allow(clippy::maybe_infinite_iter)]
fn existing_sequence(first: u32, path_for: impl Fn(u32) -> PathBuf) -> Vec<PathBuf> {
    (first..).map(path_for).take_while(|path| path.is_file()).collect()
}

/// All files of a multi-volume archive in reading order. A single-volume archive yields just the path itself.
pub fn volume_paths(path: &Path) -> Vec<PathBuf> {
    let name = file_name_of(path);
    let directory = path.parent().unwrap_or(Path::new("")).to_path_buf();
    let mut volumes = Vec::new();
    if let Some((stem, _)) = split_rar_part(&name) {
        // The digit count varies by packer: part1, part01 or part001.
        for width in 1..=4 {
            volumes = existing_sequence(1, |number| directory.join(format!("{stem}.part{number:0width$}.rar")));
            if !volumes.is_empty() {
                break;
            }
        }
    } else if let Some((stem, _)) = split_numbered_part(&name) {
        volumes = existing_sequence(1, |number| directory.join(format!("{stem}.{number:03}")));
    } else if name.to_lowercase().ends_with(".rar") {
        let stem = &name[..name.len() - 4];
        volumes = vec![path.to_path_buf()];
        volumes.extend(existing_sequence(0, |number| {
            directory.join(format!("{stem}.r{number:02}"))
        }));
    }
    if volumes.is_empty() {
        volumes.push(path.to_path_buf());
    }
    volumes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A split part named like a device must not become that device name.
    #[cfg(windows)]
    #[test]
    fn windows_base_name_avoids_device_names() {
        assert_eq!(archive_base_name(Path::new("NUL.001")), "_NUL");
    }

    /// Pins how archive extensions, tar wrappers and split suffixes are stripped from a name.
    #[test]
    fn base_names_follow_archive_rules() {
        let cases = [
            ("fotos.zip", "fotos"),
            ("quelle.tar.gz", "quelle"),
            ("spiel.part01.rar", "spiel"),
            ("film.7z.001", "film"),
            ("video.mp4.001", "video.mp4"),
            ("notiz.txt.gz", "notiz.txt"),
            (".zip", ".zip"),
        ];
        for (file, expected) in cases {
            assert_eq!(archive_base_name(Path::new(file)), expected, "{file}");
        }
    }
}
