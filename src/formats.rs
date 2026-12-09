//! Formatliste und Regeln für Archivnamen und mehrteilige Archive.

use std::path::{Path, PathBuf};

/// Ein Archivformat mit seinen Dateiendungen. `supported` sagt, ob Unpackr es entpackt.
pub struct Format {
    pub name: &'static str,
    pub extensions: &'static [&'static str],
    pub supported: bool,
}

const fn format(name: &'static str, extensions: &'static [&'static str], supported: bool) -> Format {
    Format { name, extensions, supported }
}

/// Verbreitete Archivformate, gekürzt um reine Dubletten.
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
    format("XAR Archive", &["xar", "xip", "pkg"], true),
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

/// Endungen, die nur eine Kompression über einem Tar-Archiv ausdrücken.
const TAR_WRAPPERS: [&str; 8] = [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.z", ".tar.lzma", ".tar.bz", ".tar.zst", ".tar.lz"];

fn file_name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Zerlegt `name.part03.rar` in ("name", 3). `None`, wenn der Name nicht diesem Muster folgt.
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

/// Zerlegt `name.7z.001` in ("name.7z", 1). `None`, wenn die Endung nicht aus drei Ziffern besteht.
fn split_numbered_part(name: &str) -> Option<(&str, u32)> {
    let dot = name.rfind('.')?;
    let digits = &name[dot + 1..];
    if digits.len() != 3 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((&name[..dot], digits.parse().ok()?))
}

/// Name für den Ordner oder die Datei, die aus dem Archiv entsteht: Dateiname ohne Archivendung.
pub fn archive_base_name(path: &Path) -> String {
    let name = file_name_of(path);
    let lower = name.to_lowercase();
    let base = if let Some((stem, _)) = split_rar_part(&name) {
        stem
    } else if let Some(wrapper) = TAR_WRAPPERS.iter().find(|wrapper| lower.ends_with(**wrapper)) {
        &name[..name.len() - wrapper.len()]
    } else if let Some((stem, _)) = split_numbered_part(&name) {
        // Aus "film.7z.001" wird "film", aus "video.mp4.001" wird "video.mp4".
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
    if base.is_empty() { "Archive".to_string() } else { base.to_string() }
}

fn is_archive_extension(extension: &str) -> bool {
    let lower = extension.to_lowercase();
    FORMATS.iter().any(|format| format.extensions.contains(&lower.as_str()))
}

/// Sammelt aufeinanderfolgende Teile, solange die Dateien existieren.
fn existing_sequence(first: u32, path_for: impl Fn(u32) -> PathBuf) -> Vec<PathBuf> {
    (first..).map(path_for).take_while(|path| path.is_file()).collect()
}

/// Alle Dateien eines mehrteiligen Archivs in Lesereihenfolge. Bei einem einteiligen Archiv nur der Pfad selbst.
pub fn volume_paths(path: &Path) -> Vec<PathBuf> {
    let name = file_name_of(path);
    let directory = path.parent().unwrap_or(Path::new("")).to_path_buf();
    let mut volumes = Vec::new();
    if let Some((stem, _)) = split_rar_part(&name) {
        // Die Ziffernzahl schwankt je nach Packer: part1, part01 oder part001.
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
        volumes.extend(existing_sequence(0, |number| directory.join(format!("{stem}.r{number:02}"))));
    }
    if volumes.is_empty() {
        volumes.push(path.to_path_buf());
    }
    volumes
}

#[cfg(test)]
mod tests {
    use super::*;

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
