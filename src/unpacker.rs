//! Reads the entries of an archive and writes them safely into a work folder.
//! No entry may leave the work folder, and existing files are never overwritten.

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

// Buffer for joining split files and for writing extracted data.
const COPY_BUFFER_SIZE: usize = 1024 * 1024;
// The owner must always be able to read and change extracted files, even if the archive stores narrower rights.
const OWNER_ACCESS: u32 = 0o600;
// Keeps only the rwx bits and drops setuid, setgid and sticky from the archive.
const PERMISSION_MASK: u32 = 0o777;

/// What came out of an extraction.
pub struct Summary {
    /// Names of the top-level items, in order of appearance.
    pub top_level: Vec<String>,
    /// True if some entries failed and were skipped.
    pub had_errors: bool,
}

/// Extracts one archive into a work folder.
pub struct Unpacker<'a> {
    root: &'a Path,
    settings: &'a Settings,
    volumes: &'a [PathBuf],
    rename_conflicts: bool,
    top_level: Vec<String>,
    // Original top-level name to the name actually used on disk (differs when a name was taken).
    renamed: HashMap<String, String>,
    // Character set the user picked in a prompt, reused for the rest of the archive.
    chosen_encoding: Option<u32>,
    // Set by "apply to all" on an entry error prompt.
    ignore_errors: bool,
    had_errors: bool,
    // macOS quarantine value of the archive, copied to every extracted file.
    quarantine: Option<Vec<u8>>,
    archive_size: u64,
    // Folder dates are applied at the very end, see `apply_directory_times`.
    directory_times: Vec<(PathBuf, SystemTime)>,
}

/// Builds the password callback for libarchive. It asks the user through `link`; `refused` is set when the
/// user declines, so the caller can tell a cancel apart from a real read error.
fn password_provider(link: &JobLink, refused: Rc<Cell<bool>>) -> PasswordProvider<'_> {
    let mut attempts = 0u32;
    Box::new(move || {
        // libarchive calls back again after a wrong password, so every call after the first is a retry.
        let wrong = attempts > 0;
        attempts += 1;
        if let Answer::Password { text, apply_to_all } = link.ask(Prompt::Password { wrong }) {
            if apply_to_all {
                link.remember_password(text.clone());
            }
            Some(text)
        } else {
            refused.set(true);
            None
        }
    })
}

/// True if a libarchive message reports encryption that cannot be handled by a passphrase,
/// for example encrypted headers or an unsupported cipher.
fn unsupported_encryption(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("encrypt") && !lower.contains("passphrase")
}

/// Progress as a fraction of `total`; a zero total counts as 1 to avoid dividing by zero.
#[allow(clippy::cast_precision_loss)] // progress display only; f32 precision is plenty
fn progress_fraction(done: u64, total: u64) -> f32 {
    done as f32 / total.max(1) as f32
}

impl<'a> Unpacker<'a> {
    /// Creates an unpacker for `volumes` writing into `root`. `rename_conflicts` is for extracting directly
    /// into the destination folder: taken names are avoided by renaming the new item.
    pub fn new(root: &'a Path, settings: &'a Settings, volumes: &'a [PathBuf], rename_conflicts: bool) -> Self {
        let archive_size = volumes
            .iter()
            .filter_map(|path| fs::metadata(path).ok())
            .map(|metadata| metadata.len())
            .sum();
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

    /// Extracts all entries. Prompts (password, character set, errors) go through `link`.
    /// Returns the summary, or `Cancelled` / `Failed` if the job cannot continue.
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
                // After the user declined the password, libarchive reports a read error; treat it as a cancel.
                Err(_) if refused.get() => return Err(ExtractError::Cancelled),
                Err(message) => return Err(self.fatal(&message, first)),
            };
            // Only the first entry decides these cases: a plain file is no archive, a plain split is joined.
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
        Ok(Summary {
            top_level: self.top_level,
            had_errors: self.had_errors,
        })
    }

    /// File name of the first volume, for messages.
    fn archive_name(&self) -> String {
        self.volumes[0]
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }

    /// Turns a libarchive message into a user-facing `Failed` error. `while_opening` selects the wording
    /// for archives that cannot be read at all.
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

    /// A single, uncompressed file is not an archive. Split files are the exception: they are only joined.
    fn is_plain_file(&self, reader: &ArchiveReader) -> bool {
        reader.is_raw() && !reader.is_compressed() && self.volumes.len() == 1
    }

    /// Several volumes without an archive format and without compression are a split file.
    fn is_plain_split(&self, reader: &ArchiveReader) -> bool {
        reader.is_raw() && !reader.is_compressed() && self.volumes.len() > 1
    }

    /// Joins the volumes of a split file in order.
    /// This deliberately bypasses libarchive: there, the content of small volumes arrived twice.
    fn join_volumes(mut self, link: &JobLink) -> Result<Summary, ExtractError> {
        let name = formats::archive_base_name(&self.volumes[0]);
        let relative = self.map_top_level(Path::new(&name));
        let joined = self.copy_volumes(&relative, link);
        if link.cancelled() {
            return Err(ExtractError::Cancelled);
        }
        joined.map_err(|error| self.fatal(&error.to_string(), false))?;
        Ok(Summary {
            top_level: self.top_level,
            had_errors: false,
        })
    }

    /// Appends every volume to a new file at `relative`. On cancel the partial file is removed.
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
                    // Close the handle first, then delete: a partial file would look like a complete one.
                    drop(file);
                    return fs::remove_file(&path);
                }
                file.write_all(&buffer[..count])?;
                written += count as u64;
                link.report(
                    progress_fraction(written, self.archive_size),
                    &relative.to_string_lossy(),
                );
            }
        }
        if let Some(value) = &self.quarantine {
            placement::apply_quarantine(&file, value);
        }
        Ok(())
    }

    /// Extraction progress as a fraction of the total archive size.
    fn fraction(&self, reader: &ArchiveReader) -> f32 {
        progress_fraction(reader.consumed_bytes(), self.archive_size)
    }

    /// Target path of an entry relative to the work folder. `None` for entries that are skipped.
    fn target_path(
        &mut self,
        entry: &EntryInfo,
        reader: &ArchiveReader,
        link: &JobLink,
    ) -> Result<Option<PathBuf>, ExtractError> {
        // Compressed single files have no name inside the archive. It comes from the archive's file name.
        let name = if reader.is_raw() {
            formats::archive_base_name(&self.volumes[0])
        } else {
            self.decode_name(&entry.raw_path, link)?
        };
        // Sanitizing strips `..` and absolute prefixes, so the path cannot point outside the work folder.
        let Some(relative) = safe_paths::sanitize(&name) else {
            return Ok(None);
        };
        Ok(Some(self.map_top_level(&relative)))
    }

    /// Decodes an entry name: with the fixed character set, with a confidently detected one, or after asking.
    fn decode_name(&mut self, raw: &[u8], link: &JobLink) -> Result<String, ExtractError> {
        // ASCII is identical in every supported character set, so no decision is needed.
        if raw.is_ascii() {
            return Ok(String::from_utf8_lossy(raw).into_owned());
        }
        let fixed = self.settings.filename_encoding.or(self.chosen_encoding);
        if let Some(text) = fixed.and_then(|id| encoding::decode(raw, id)) {
            return Ok(text);
        }
        let detection = encoding::detect(raw);
        let confident = detection.confidence * 100.0 >= f32::from(self.settings.detection_threshold);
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

    /// Records the top-level item and, when extracting directly, avoids taken names. Returns the path to use.
    fn map_top_level(&mut self, relative: &Path) -> PathBuf {
        let mut parts = relative.iter();
        let first = parts.next().unwrap_or_default().to_string_lossy().into_owned();
        let mapped = if let Some(mapped) = self.renamed.get(&first) {
            mapped.clone()
        } else {
            let mapped = if self.rename_conflicts {
                // The first time a name appears, pick a free one and keep it for all later entries below it.
                let free = placement::unique_path(&self.root.join(&first));
                free.file_name().unwrap_or_default().to_string_lossy().into_owned()
            } else {
                first.clone()
            };
            self.renamed.insert(first, mapped.clone());
            self.top_level.push(mapped.clone());
            mapped
        };
        Path::new(&mapped).join(parts.as_path())
    }

    /// Writes one entry to disk according to its kind. Errors are returned as text for the error prompt.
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

    /// Creates a folder and remembers its date for later.
    fn make_directory(&mut self, entry: &EntryInfo, relative: &Path) -> io::Result<()> {
        let path = safe_paths::real_directory(self.root, relative)?;
        if let Some(time) = entry_time(entry) {
            self.directory_times.push((path, time));
        }
        Ok(())
    }

    /// Writes a regular file. On any failure the partial file is deleted.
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
        let file = copied.and_then(|()| {
            output
                .into_inner()
                .map_err(|error| format!("Write failed: {}", error.error()))
        });
        let file = match file {
            Ok(file) => file,
            Err(message) => {
                // A half-written file looks like a complete one and would be a trap.
                let _ = fs::remove_file(&path);
                return Err(message);
            }
        };
        self.finish_file(&file, entry);
        Ok(())
    }

    /// Writes the blocks of the current entry at their positions. Gaps stay zeros and the final length is correct.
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
            // Blocks jumping backwards would silently overwrite data already written. That is a broken archive.
            if block.offset < position {
                return Err("Invalid position in archive".to_string());
            }
            // Sparse files skip over holes; seeking leaves them as zeros without writing them.
            if block.offset > position {
                output.seek(SeekFrom::Start(block.offset)).map_err(failed)?;
            }
            output.write_all(block.bytes).map_err(failed)?;
            position = block.offset + block.bytes.len() as u64;
            link.report(self.fraction(reader), item);
        };
        output.flush().map_err(failed)?;
        // If a sparse file ends in a hole, its length only exists in the end offset.
        let length = position.max(end);
        if output.get_ref().metadata().map_err(failed)?.len() < length {
            output.get_ref().set_len(length).map_err(failed)?;
        }
        Ok(())
    }

    /// Applies date, quarantine mark and permissions. If one fails, the file is still usable, so errors are ignored.
    fn finish_file(&self, file: &File, entry: &EntryInfo) {
        if let Some(time) = entry_time(entry) {
            let _ = file.set_modified(time);
        }
        if let Some(value) = &self.quarantine {
            placement::apply_quarantine(file, value);
        }
        // 0 means "not stored in the archive": keep the default rights then.
        if entry.permissions != 0 {
            let mode = (entry.permissions & PERMISSION_MASK) | OWNER_ACCESS;
            let _ = file.set_permissions(fs::Permissions::from_mode(mode));
        }
    }

    /// Creates a symlink. The target is stored unchanged. Later entries cannot write through it: every path
    /// the unpacker writes to or links from is resolved with `safe_paths`, which refuses symlinked folders.
    fn make_symlink(&mut self, entry: &EntryInfo, relative: &Path) -> io::Result<()> {
        let target = entry
            .link_target
            .as_deref()
            .ok_or_else(|| io::Error::other("Link without target"))?;
        let path = placement::unique_path(&safe_paths::target_in_parent(self.root, relative)?);
        std::os::unix::fs::symlink(OsStr::from_bytes(target), path)
    }

    /// Creates a hardlink. Hardlinks point to an already extracted file of the same archive.
    fn make_hardlink(&mut self, entry: &EntryInfo, relative: &Path) -> io::Result<()> {
        let target = entry
            .link_target
            .as_deref()
            .ok_or_else(|| io::Error::other("Link without target"))?;
        // The target is sanitized and mapped like any entry path, so `../` and absolute paths are refused.
        let mapped = safe_paths::sanitize(&String::from_utf8_lossy(target))
            .map(|path| self.map_top_level(&path))
            .ok_or_else(|| io::Error::other("Link points outside the archive"))?;
        // `existing_in_parent` checks every folder on the way without creating any. A plain `join` would let an
        // earlier symlink entry (`door -> ~/.ssh`) route the link to a file outside the work folder.
        let source = safe_paths::existing_in_parent(self.root, &mapped)?;
        // `symlink_metadata` does not follow the last component: a symlink is refused instead of being linked to.
        if !fs::symlink_metadata(&source)?.is_file() {
            return Err(io::Error::other("Link target is not a file"));
        }
        fs::hard_link(
            source,
            placement::unique_path(&safe_paths::target_in_parent(self.root, relative)?),
        )
    }

    /// Handles a failed entry: unsupported encryption aborts the job; other errors are counted and, unless
    /// "apply to all" was chosen, the user decides whether to continue.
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

    /// Folders get their date last, because every write inside them changes it again.
    fn apply_directory_times(&self) {
        // Reverse order: children before parents, so setting a child's date cannot touch a parent's date again.
        for (path, time) in self.directory_times.iter().rev() {
            let _ = placement::set_modified(path, *time);
        }
    }
}

/// Modification time of an entry, or `None` if the archive stores none or a date before 1970.
fn entry_time(entry: &EntryInfo) -> Option<SystemTime> {
    let seconds = u64::try_from(entry.modified?).ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
}
