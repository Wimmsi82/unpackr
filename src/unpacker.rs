//! Reads the entries of an archive and writes them safely into a work folder.
//! No entry may leave the work folder, and existing files are never overwritten.

mod failures;
mod guard;
mod links;
mod names;
mod split;

use std::cell::Cell;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use crate::extract::ExtractError;
use crate::libarchive::{ArchiveReader, Block, EntryInfo, EntryKind, PasswordProvider};
use crate::placement;
use crate::platform;
use crate::queue::{Answer, JobLink, Prompt};
use crate::safe_paths;
use crate::safety::{self, ExpansionLimit, SafetyReport};
use crate::settings::Settings;
use guard::BombState;
use links::{CreatedItems, CreatedLink, LinkFailure, LinkSources};

// Buffer for joining split files and for writing extracted data.
const COPY_BUFFER_SIZE: usize = 1024 * 1024;
// The owner must always be able to read and change extracted files, even if the archive stores narrower rights.
const OWNER_ACCESS: u32 = 0o600;
// Keeps only the rwx bits and drops setuid, setgid and sticky from the archive.
const PERMISSION_MASK: u32 = 0o777;

/// What came out of an extraction.
pub struct Summary {
    /// Names of the top-level items the job created, in order of first creation, without duplicates.
    pub top_level: Vec<String>,
    /// True if some entries failed and were skipped.
    pub had_errors: bool,
    /// What the archive tried to do.
    pub report: SafetyReport,
}

/// Extracts one archive into a work folder.
pub struct Unpacker<'a> {
    root: &'a Path,
    settings: &'a Settings,
    volumes: &'a [PathBuf],
    rename_conflicts: bool,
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
    report: SafetyReport,
    limit: ExpansionLimit,
    // Where the archive-bomb guard stands; see `guard.rs`.
    bomb: BombState,
    // Symlinks created by this job, judged once all entries are on disk (see `count_outside_links`).
    created_links: Vec<CreatedLink>,
    // The top-level items this job really created, with their identity; see `links.rs`.
    created: CreatedItems,
    // Where files ended up and which are still empty, for the hard links that point at them.
    link_sources: LinkSources,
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
            renamed: HashMap::new(),
            chosen_encoding: None,
            ignore_errors: false,
            had_errors: false,
            quarantine: platform::read_origin_mark(&volumes[0]),
            archive_size,
            directory_times: Vec::new(),
            report: SafetyReport::default(),
            limit: ExpansionLimit::default(),
            bomb: BombState::default(),
            created_links: Vec::new(),
            created: CreatedItems::default(),
            link_sources: LinkSources::default(),
        }
    }

    /// Replaces the archive-bomb limit. Only extract.rs passes one, so tests can lower it.
    pub fn with_limit(mut self, limit: ExpansionLimit) -> Self {
        self.limit = limit;
        self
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
                Err(message) => {
                    self.reading_failed(&message, reader.content_failed(), link)?;
                    break;
                }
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
            self.report.entries += 1;
            self.guard_entries(link)?;
            let Some(relative) = self.target_path(&entry, &reader, link)? else {
                continue;
            };
            link.report(self.fraction(&reader), &relative.to_string_lossy());
            if let Err(message) = self.write_entry(&mut reader, &entry, &relative, link) {
                if self.bomb.refused {
                    return Err(self.refuse_expansion());
                }
                if refused.get() || link.cancelled() {
                    return Err(ExtractError::Cancelled);
                }
                self.entry_failed(&relative, &message, link)?;
            }
        }
        self.apply_directory_times();
        self.count_outside_links(link)?;
        Ok(self.into_summary())
    }

    /// Hands the collected results over to the caller.
    fn into_summary(self) -> Summary {
        // Every created item counts, also a duplicate that got a free name (`a-1.txt`). An item missing here would
        // be deleted together with the temporary folder.
        let top_level = self
            .created
            .names()
            .map(|name| name.to_string_lossy().into_owned())
            .collect();
        Summary {
            top_level,
            had_errors: self.had_errors,
            report: self.report,
        }
    }

    /// A single, uncompressed file is not an archive. Split files are the exception: they are only joined.
    fn is_plain_file(&self, reader: &ArchiveReader) -> bool {
        reader.is_raw() && !reader.is_compressed() && self.volumes.len() == 1
    }

    /// Several volumes without an archive format and without compression are a split file.
    fn is_plain_split(&self, reader: &ArchiveReader) -> bool {
        reader.is_raw() && !reader.is_compressed() && self.volumes.len() > 1
    }

    /// Extraction progress as a fraction of the total archive size.
    fn fraction(&self, reader: &ArchiveReader) -> f32 {
        progress_fraction(reader.consumed_bytes(), self.archive_size)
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
            EntryKind::Hardlink => match self.make_hardlink(entry, relative) {
                Ok(path) if entry.content_size > 0 => self.fill_hardlink(reader, entry, &path, link),
                Ok(_) => Ok(()),
                // Only policy refusals are findings; a missing source or a full disk is an ordinary error.
                Err(LinkFailure::Refused(message)) => {
                    self.report.refused_links += 1;
                    Err(message)
                }
                Err(LinkFailure::Failed(error)) => Err(error.to_string()),
            },
            EntryKind::Other => {
                self.report.special_skipped += 1;
                Ok(())
            }
        }
    }

    /// Creates a folder and remembers its date for later.
    fn make_directory(&mut self, entry: &EntryInfo, relative: &Path) -> io::Result<()> {
        let path = self.create_directories(relative)?;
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
        let wanted = self.create_parent(relative).map_err(|error| error.to_string())?;
        let (file, path) = safe_paths::create_new_file(&wanted).map_err(|error| error.to_string())?;
        self.note_created(&path);
        let item = relative.to_string_lossy();
        let file = match self.fill_file(reader, file, &item, link) {
            Ok(file) => file,
            Err(message) => {
                // A half-written file looks like a complete one and would be a trap.
                let _ = fs::remove_file(&path);
                self.forget_created(&path);
                return Err(message);
            }
        };
        self.report.executables += u64::from(safety::is_executable(entry.permissions, &item));
        self.finish_file(&file, &path, entry);
        self.link_sources.record_file(relative, &path, &file);
        Ok(())
    }

    /// Writes the content of the current entry into the empty `file` and returns the file. On failure the caller
    /// has to deal with the partial content; the report does not count it.
    fn fill_file(
        &mut self,
        reader: &mut ArchiveReader,
        file: File,
        item: &str,
        link: &JobLink,
    ) -> Result<File, String> {
        let mut output = io::BufWriter::with_capacity(COPY_BUFFER_SIZE, file);
        let written_before = self.report.written_bytes;
        let copied = self.copy_blocks(reader, &mut output, item, link);
        let written = copied.and_then(|()| {
            output
                .into_inner()
                .map_err(|error| format!("Write failed: {}", error.error()))
        });
        if written.is_err() {
            self.report.written_bytes = written_before;
        }
        written
    }

    /// Writes the blocks of the current entry at their positions. Gaps stay zeros and the final length is correct.
    fn copy_blocks(
        &mut self,
        reader: &mut ArchiveReader,
        output: &mut io::BufWriter<File>,
        item: &str,
        link: &JobLink,
    ) -> Result<(), String> {
        let failed = |error: io::Error| format!("Write failed: {error}");
        let start = self.bomb.logical_bytes;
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
            let extent = block.offset.saturating_add(block.bytes.len() as u64);
            // Checked before seeking: a sparse entry can claim terabytes of holes with a few bytes of payload.
            self.guard_size(start.saturating_add(extent), link)?;
            // Sparse files skip over holes; seeking leaves them as zeros without writing them.
            if block.offset > position {
                output.seek(SeekFrom::Start(block.offset)).map_err(failed)?;
            }
            output.write_all(block.bytes).map_err(failed)?;
            position = extent;
            self.report.written_bytes += block.bytes.len() as u64;
            link.report(self.fraction(reader), item);
        };
        output.flush().map_err(failed)?;
        // If a sparse file ends in a hole, its length only exists in the end offset.
        let length = position.max(end);
        self.guard_size(start.saturating_add(length), link)?;
        if output.get_ref().metadata().map_err(failed)?.len() < length {
            output.get_ref().set_len(length).map_err(failed)?;
        }
        self.bomb.logical_bytes = start.saturating_add(length);
        Ok(())
    }

    /// Applies origin mark, date and permissions. If one fails, the file is still usable, so errors are ignored.
    fn finish_file(&self, file: &File, path: &Path, entry: &EntryInfo) {
        // The origin mark comes before the date: on Windows, writing the mark stream changes the modification time.
        if let Some(value) = &self.quarantine {
            platform::apply_origin_mark(file, path, value);
        }
        if let Some(time) = entry_time(entry) {
            let _ = file.set_modified(time);
        }
        // 0 means "not stored in the archive": keep the default rights then.
        if entry.permissions != 0 {
            let mode = (entry.permissions & PERMISSION_MASK) | OWNER_ACCESS;
            platform::set_file_mode(file, mode);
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
