//! Liest die Einträge eines Archivs und schreibt sie sicher in einen Arbeitsordner.
//! Kein Eintrag darf den Arbeitsordner verlassen, und Vorhandenes wird nie überschrieben.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use crate::encoding;
use crate::extract::ExtractError;
use crate::formats;
use crate::libarchive::{ArchiveReader, Block, EntryInfo, EntryKind, PasswordProvider};
use crate::placement;
use crate::queue::{Answer, JobLink, Prompt};
use crate::safe_paths;
use crate::settings::Settings;

// Puffer für das Zusammenfügen geteilter Dateien und für das Schreiben entpackter Daten.
const COPY_BUFFER_SIZE: usize = 1024 * 1024;
// Der Eigentümer muss Entpacktes immer lesen und ändern können, auch wenn das Archiv engere Rechte nennt.
const OWNER_ACCESS: u32 = 0o600;
const PERMISSION_MASK: u32 = 0o777;

/// Was beim Entpacken herauskam.
pub struct Summary {
    /// Namen der Objekte auf oberster Ebene, in der Reihenfolge ihres Auftretens.
    pub top_level: Vec<String>,
    pub had_errors: bool,
}

/// Entpackt ein Archiv in einen Arbeitsordner.
pub struct Unpacker<'a> {
    root: &'a Path,
    settings: &'a Settings,
    volumes: &'a [PathBuf],
    rename_conflicts: bool,
    top_level: Vec<String>,
    renamed: HashMap<String, String>,
    chosen_encoding: Option<u32>,
    ignore_errors: bool,
    had_errors: bool,
    quarantine: Option<Vec<u8>>,
    archive_size: u64,
    directory_times: Vec<(PathBuf, SystemTime)>,
}

fn password_provider<'a>(link: &'a JobLink, refused: Rc<Cell<bool>>) -> PasswordProvider<'a> {
    let mut attempts = 0u32;
    Box::new(move || {
        let wrong = attempts > 0;
        attempts += 1;
        match link.ask(Prompt::Password { wrong }) {
            Answer::Password { text, apply_to_all } => {
                if apply_to_all {
                    link.remember_password(text.clone());
                }
                Some(text)
            }
            _ => {
                refused.set(true);
                None
            }
        }
    })
}

fn unsupported_encryption(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("encrypt") && !lower.contains("passphrase")
}

impl<'a> Unpacker<'a> {
    /// `rename_conflicts` gilt für das Entpacken direkt in den Zielordner: belegte Namen weichen aus.
    pub fn new(root: &'a Path, settings: &'a Settings, volumes: &'a [PathBuf], rename_conflicts: bool) -> Self {
        let archive_size = volumes.iter().filter_map(|path| fs::metadata(path).ok()).map(|metadata| metadata.len()).sum();
        Unpacker {
            root,
            settings,
            volumes,
            rename_conflicts,
            top_level: Vec::new(),
            renamed: HashMap::new(),
            chosen_encoding: None,
            ignore_errors: false,
            had_errors: false,
            quarantine: placement::read_quarantine(&volumes[0]),
            archive_size,
            directory_times: Vec::new(),
        }
    }

    /// Entpackt alle Einträge. Rückfragen (Passwort, Zeichensatz, Fehler) laufen über `link`.
    pub fn unpack(mut self, link: &JobLink) -> Result<Summary, ExtractError> {
        let refused = Rc::new(Cell::new(false));
        let remembered = link.remembered_password();
        let provider = password_provider(link, refused.clone());
        let mut reader = ArchiveReader::open(self.volumes, remembered.as_deref(), provider)
            .map_err(|message| self.fatal(&message, true))?;
        let mut first = true;
        loop {
            if link.cancelled() {
                return Err(ExtractError::Cancelled);
            }
            let entry = match reader.next_entry() {
                Ok(Some(entry)) => entry,
                Ok(None) => break,
                Err(_) if refused.get() => return Err(ExtractError::Cancelled),
                Err(message) => return Err(self.fatal(&message, first)),
            };
            if first && self.is_plain_file(&reader) {
                return Err(self.fatal("unrecognized archive format", true));
            }
            if first && self.is_plain_split(&reader) {
                drop(reader);
                return self.join_volumes(link);
            }
            first = false;
            let Some(relative) = self.target_path(&entry, &reader, link)? else {
                continue;
            };
            link.report(self.fraction(&reader), &relative.to_string_lossy());
            if let Err(message) = self.write_entry(&mut reader, &entry, &relative, link) {
                if refused.get() || link.cancelled() {
                    return Err(ExtractError::Cancelled);
                }
                self.entry_failed(&relative, &message, link)?;
            }
        }
        self.apply_directory_times();
        Ok(Summary { top_level: self.top_level, had_errors: self.had_errors })
    }

    fn archive_name(&self) -> String {
        self.volumes[0].file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    fn fatal(&self, message: &str, while_opening: bool) -> ExtractError {
        let name = self.archive_name();
        let text = if unsupported_encryption(message) {
            format!("“{name}” is password-protected. This format does not support passwords yet.")
        } else if while_opening {
            format!("The contents of “{name}” cannot be extracted ({message}).")
        } else {
            format!("A problem occurred while reading “{name}”: {message}")
        };
        ExtractError::Failed(text)
    }

    /// Eine einzelne, unkomprimierte Datei ist kein Archiv. Ausnahme: geteilte Dateien, die nur zusammengefügt werden.
    fn is_plain_file(&self, reader: &ArchiveReader) -> bool {
        reader.is_raw() && !reader.is_compressed() && self.volumes.len() == 1
    }

    /// Mehrere Teile ohne Archivformat und ohne Kompression sind eine geteilte Datei.
    fn is_plain_split(&self, reader: &ArchiveReader) -> bool {
        reader.is_raw() && !reader.is_compressed() && self.volumes.len() > 1
    }

    /// Fügt die Teile einer geteilten Datei der Reihe nach zusammen.
    /// Das läuft bewusst an libarchive vorbei: dort kam der Inhalt kleiner Teile doppelt an.
    fn join_volumes(mut self, link: &JobLink) -> Result<Summary, ExtractError> {
        let name = formats::archive_base_name(&self.volumes[0]);
        let relative = self.map_top_level(Path::new(&name));
        let joined = self.copy_volumes(&relative, link);
        if link.cancelled() {
            return Err(ExtractError::Cancelled);
        }
        joined.map_err(|error| self.fatal(&error.to_string(), false))?;
        Ok(Summary { top_level: self.top_level, had_errors: false })
    }

    fn copy_volumes(&self, relative: &Path, link: &JobLink) -> io::Result<()> {
        let (mut file, path) = safe_paths::create_new_file(&safe_paths::target_in_parent(self.root, relative)?)?;
        let mut buffer = vec![0u8; COPY_BUFFER_SIZE];
        let mut written = 0u64;
        for volume in self.volumes {
            let mut part = File::open(volume)?;
            loop {
                let count = part.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                if link.cancelled() {
                    drop(file);
                    return fs::remove_file(&path);
                }
                file.write_all(&buffer[..count])?;
                written += count as u64;
                link.report(written as f32 / self.archive_size.max(1) as f32, &relative.to_string_lossy());
            }
        }
        if let Some(value) = &self.quarantine {
            placement::apply_quarantine(&file, value);
        }
        Ok(())
    }

    fn fraction(&self, reader: &ArchiveReader) -> f32 {
        reader.consumed_bytes() as f32 / self.archive_size.max(1) as f32
    }

    /// Zielpfad eines Eintrags relativ zum Arbeitsordner. `None` für Einträge, die übersprungen werden.
    fn target_path(
        &mut self,
        entry: &EntryInfo,
        reader: &ArchiveReader,
        link: &JobLink,
    ) -> Result<Option<PathBuf>, ExtractError> {
        // Komprimierte Einzeldateien haben keinen Namen im Archiv. Er ergibt sich aus dem Dateinamen des Archivs.
        let name = if reader.is_raw() {
            formats::archive_base_name(&self.volumes[0])
        } else {
            self.decode_name(&entry.raw_path, link)?
        };
        let Some(relative) = safe_paths::sanitize(&name) else {
            return Ok(None);
        };
        Ok(Some(self.map_top_level(&relative)))
    }

    /// Wählt den Zeichensatz: fest eingestellt, sicher erkannt oder nachgefragt.
    fn decode_name(&mut self, raw: &[u8], link: &JobLink) -> Result<String, ExtractError> {
        if raw.is_ascii() {
            return Ok(String::from_utf8_lossy(raw).into_owned());
        }
        let fixed = self.settings.filename_encoding.or(self.chosen_encoding);
        if let Some(text) = fixed.and_then(|id| encoding::decode(raw, id)) {
            return Ok(text);
        }
        let detection = encoding::detect(raw);
        let confident = detection.confidence * 100.0 >= self.settings.detection_threshold as f32;
        if let Some(text) = confident.then(|| encoding::decode(raw, detection.encoding)).flatten() {
            return Ok(text);
        }
        match link.ask(Prompt::Encoding { sample: raw.to_vec() }) {
            Answer::Encoding(id) => {
                self.chosen_encoding = Some(id);
                Ok(encoding::decode(raw, id).unwrap_or_else(|| String::from_utf8_lossy(raw).into_owned()))
            }
            _ => Err(ExtractError::Cancelled),
        }
    }

    /// Merkt sich das oberste Objekt und weicht beim direkten Entpacken belegten Namen aus.
    fn map_top_level(&mut self, relative: &Path) -> PathBuf {
        let mut parts = relative.iter();
        let first = parts.next().unwrap_or_default().to_string_lossy().into_owned();
        let mapped = match self.renamed.get(&first) {
            Some(mapped) => mapped.clone(),
            None => {
                let mapped = if self.rename_conflicts {
                    let free = placement::unique_path(&self.root.join(&first));
                    free.file_name().unwrap_or_default().to_string_lossy().into_owned()
                } else {
                    first.clone()
                };
                self.renamed.insert(first, mapped.clone());
                self.top_level.push(mapped.clone());
                mapped
            }
        };
        Path::new(&mapped).join(parts.as_path())
    }

    fn write_entry(
        &mut self,
        reader: &mut ArchiveReader,
        entry: &EntryInfo,
        relative: &Path,
        link: &JobLink,
    ) -> Result<(), String> {
        let described = |error: io::Error| error.to_string();
        match entry.kind {
            EntryKind::Directory => self.make_directory(entry, relative).map_err(described),
            EntryKind::File => self.write_file(reader, entry, relative, link),
            EntryKind::Symlink => self.make_symlink(entry, relative).map_err(described),
            EntryKind::Hardlink => self.make_hardlink(entry, relative).map_err(described),
            EntryKind::Other => Ok(()),
        }
    }

    fn make_directory(&mut self, entry: &EntryInfo, relative: &Path) -> io::Result<()> {
        let path = safe_paths::real_directory(self.root, relative)?;
        if let Some(time) = entry_time(entry) {
            self.directory_times.push((path, time));
        }
        Ok(())
    }

    fn write_file(
        &mut self,
        reader: &mut ArchiveReader,
        entry: &EntryInfo,
        relative: &Path,
        link: &JobLink,
    ) -> Result<(), String> {
        let wanted = safe_paths::target_in_parent(self.root, relative).map_err(|error| error.to_string())?;
        let (file, path) = safe_paths::create_new_file(&wanted).map_err(|error| error.to_string())?;
        let mut output = io::BufWriter::with_capacity(COPY_BUFFER_SIZE, file);
        let item = relative.to_string_lossy();
        let copied = self.copy_blocks(reader, &mut output, &item, link);
        let file = copied.and_then(|()| output.into_inner().map_err(|error| format!("Write failed: {}", error.error())));
        let file = match file {
            Ok(file) => file,
            Err(message) => {
                // Eine halbe Datei sieht aus wie eine ganze und wäre eine Falle.
                let _ = fs::remove_file(&path);
                return Err(message);
            }
        };
        self.finish_file(&file, entry);
        Ok(())
    }

    /// Schreibt die Blöcke des aktuellen Eintrags an ihre Position. Lücken bleiben Nullen, die Länge stimmt am Ende.
    fn copy_blocks(
        &self,
        reader: &mut ArchiveReader,
        output: &mut io::BufWriter<File>,
        item: &str,
        link: &JobLink,
    ) -> Result<(), String> {
        let failed = |error: io::Error| format!("Write failed: {error}");
        let mut position = 0u64;
        let end = loop {
            if link.cancelled() {
                return Err("Cancelled".to_string());
            }
            let block = match reader.next_block()? {
                Block::End(end) => break end,
                Block::Data(block) => block,
            };
            // Rückwärts springende Blöcke würden Geschriebenes still überschreiben. Das ist ein defektes Archiv.
            if block.offset < position {
                return Err("Invalid position in archive".to_string());
            }
            if block.offset > position {
                output.seek(SeekFrom::Start(block.offset)).map_err(failed)?;
            }
            output.write_all(block.bytes).map_err(failed)?;
            position = block.offset + block.bytes.len() as u64;
            link.report(self.fraction(reader), item);
        };
        output.flush().map_err(failed)?;
        // Endet eine dünn besetzte Datei mit einer Lücke, steht ihre Länge nur im Ende-Offset.
        let length = position.max(end);
        if output.get_ref().metadata().map_err(failed)?.len() < length {
            output.get_ref().set_len(length).map_err(failed)?;
        }
        Ok(())
    }

    /// Datum, Quarantäne-Marke und Rechte. Scheitert eines davon, bleibt die Datei trotzdem brauchbar.
    fn finish_file(&self, file: &File, entry: &EntryInfo) {
        if let Some(time) = entry_time(entry) {
            let _ = file.set_modified(time);
        }
        if let Some(value) = &self.quarantine {
            placement::apply_quarantine(file, value);
        }
        if entry.permissions != 0 {
            let mode = (entry.permissions & PERMISSION_MASK) | OWNER_ACCESS;
            let _ = file.set_permissions(fs::Permissions::from_mode(mode));
        }
    }

    fn make_symlink(&mut self, entry: &EntryInfo, relative: &Path) -> io::Result<()> {
        let target = entry.link_target.as_deref().ok_or_else(|| io::Error::other("Link without target"))?;
        let path = placement::unique_path(&safe_paths::target_in_parent(self.root, relative)?);
        std::os::unix::fs::symlink(OsStr::from_bytes(target), path)
    }

    /// Harte Verweise zeigen auf eine schon entpackte Datei desselben Archivs.
    fn make_hardlink(&mut self, entry: &EntryInfo, relative: &Path) -> io::Result<()> {
        let target = entry.link_target.as_deref().ok_or_else(|| io::Error::other("Link without target"))?;
        let source = safe_paths::sanitize(&String::from_utf8_lossy(target))
            .map(|path| self.root.join(self.map_top_level(&path)))
            .ok_or_else(|| io::Error::other("Link points outside the archive"))?;
        if !fs::symlink_metadata(&source)?.is_file() {
            return Err(io::Error::other("Link target is not a file"));
        }
        fs::hard_link(source, placement::unique_path(&safe_paths::target_in_parent(self.root, relative)?))
    }

    fn entry_failed(&mut self, relative: &Path, message: &str, link: &JobLink) -> Result<(), ExtractError> {
        if unsupported_encryption(message) {
            return Err(self.fatal(message, false));
        }
        self.had_errors = true;
        if self.ignore_errors {
            return Ok(());
        }
        let text = format!(
            "“{}” could not be extracted from “{}”: {message}",
            relative.display(),
            self.archive_name()
        );
        match link.ask(Prompt::EntryError { message: text }) {
            Answer::Continue { apply_to_all } => {
                self.ignore_errors = apply_to_all;
                Ok(())
            }
            _ => Err(ExtractError::Cancelled),
        }
    }

    /// Ordner bekommen ihr Datum zum Schluss, weil jedes Schreiben darin es wieder ändert.
    fn apply_directory_times(&self) {
        for (path, time) in self.directory_times.iter().rev() {
            let _ = placement::set_modified(path, *time);
        }
    }
}

fn entry_time(entry: &EntryInfo) -> Option<SystemTime> {
    let seconds = u64::try_from(entry.modified?).ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
}
