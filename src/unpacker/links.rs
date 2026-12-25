//! Symlinks and hard links of an archive, the check of where the symlinks really lead once everything is
//! on disk, and the removal of a job's items after the user stopped a suspected archive bomb.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use super::Unpacker;
use crate::extract::ExtractError;
use crate::libarchive::{ArchiveReader, EntryInfo};
use crate::placement;
use crate::platform;
use crate::queue::JobLink;
use crate::safe_paths;
use crate::safety;

// How many links are judged between two looks at the cancel flag; each one costs a few file system calls.
const CANCEL_CHECK_INTERVAL: usize = 1024;

/// A symlink this job created, kept until all entries are written so its real destination can be judged.
// Windows creates no symlinks, so nothing constructs this type there.
#[cfg_attr(windows, allow(dead_code))]
pub(super) struct CreatedLink {
    /// Where the link was created on disk.
    path: PathBuf,
    /// The entry path below the work folder, for the textual fallback.
    relative: PathBuf,
    /// The link target as stored in the archive.
    target: Vec<u8>,
}

/// A top-level item of the work folder that this job really created, with the identity it had then.
struct CreatedItem {
    name: OsString,
    device: u64,
    inode: u64,
}

/// The top-level items this job created, in order of first creation. Names that were only picked for entries
/// that failed or were refused never show up here, so a file the user (or another program) put under such
/// a name in the meantime is never mistaken for the job's own.
#[derive(Default)]
pub(super) struct CreatedItems {
    items: Vec<CreatedItem>,
    names: HashSet<OsString>,
}

impl CreatedItems {
    /// Remembers the item at `name` with the identity `(device, inode)`; a name already known is kept as is.
    fn record(&mut self, name: OsString, (device, inode): (u64, u64)) {
        if self.names.insert(name.clone()) {
            self.items.push(CreatedItem { name, device, inode });
        }
    }

    /// Forgets `name`, for example after its partial file was deleted again.
    fn forget(&mut self, name: &OsStr) {
        if self.names.remove(name) {
            // Usually the newest item, so search from the end.
            if let Some(index) = self.items.iter().rposition(|item| item.name == name) {
                self.items.remove(index);
            }
        }
    }

    /// Names of the created items, in order of first creation.
    pub(super) fn names(&self) -> impl Iterator<Item = &OsString> {
        self.items.iter().map(|item| &item.name)
    }

    /// Removes every item below `root` that is still the one this job created. Links are removed, never
    /// followed: `symlink_metadata` decides how to remove. A name that now holds a different file (same name,
    /// other device or inode) belongs to someone else and stays.
    fn remove_from(&self, root: &Path) {
        for item in &self.items {
            let path = root.join(&item.name);
            if platform::identity(&path).ok() != Some((item.device, item.inode)) {
                continue;
            }
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            let _ = if metadata.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
        }
    }
}

/// What later hard links need to know about the files this job wrote.
#[derive(Default)]
pub(super) struct LinkSources {
    /// Entry path to the path really used, only for files that had to get another name. The latest one wins, as
    /// a hard link refers to the version stored before it.
    renamed: HashMap<PathBuf, PathBuf>,
    /// Identities (see `platform::file_identity`) of the files this job created without content.
    empty: HashSet<(u64, u64)>,
}

impl LinkSources {
    /// Remembers a finished file: the entry path `relative` was written to `path`.
    pub(super) fn record_file(&mut self, relative: &Path, path: &Path, file: &File) {
        self.record_name(relative, path);
        if file.metadata().is_ok_and(|metadata| metadata.len() == 0) {
            if let Ok(identity) = platform::file_identity(file) {
                self.empty.insert(identity);
            }
        }
    }

    /// Remembers the name on disk if it differs from the one the entry asked for.
    fn record_name(&mut self, relative: &Path, path: &Path) {
        if let Some(name) = path.file_name().filter(|name| Some(*name) != relative.file_name()) {
            self.renamed
                .insert(relative.to_path_buf(), relative.with_file_name(name));
        }
    }

    /// Where the file of the entry path `relative` really is.
    fn locate(&self, relative: PathBuf) -> PathBuf {
        self.renamed.get(&relative).cloned().unwrap_or(relative)
    }

    /// True if `file` is one that this job created without content.
    fn is_own_empty_file(&self, file: &File) -> bool {
        platform::file_identity(file).is_ok_and(|identity| self.empty.contains(&identity))
    }
}

/// Why a hard link was not created.
pub(super) enum LinkFailure {
    /// Refused on purpose: the target is behind a symlink, is not a regular file, or leaves the archive.
    Refused(String),
    /// An ordinary I/O problem, such as a missing source or a full disk.
    Failed(io::Error),
}

impl From<io::Error> for LinkFailure {
    /// Plain I/O errors are not policy decisions.
    fn from(error: io::Error) -> Self {
        LinkFailure::Failed(error)
    }
}

/// The link target of an entry, or an error for a link entry without one.
fn link_target(entry: &EntryInfo) -> io::Result<&[u8]> {
    entry
        .link_target
        .as_deref()
        .ok_or_else(|| io::Error::other("Link without target"))
}

impl Unpacker<'_> {
    /// Creates a symlink. The target is stored unchanged. Later entries cannot write through it: every path
    /// the unpacker writes to or links from is resolved with `safe_paths`, which refuses symlinked folders.
    /// Where it really leads is judged after the last entry, in [`Self::count_outside_links`].
    #[cfg(unix)]
    pub(super) fn make_symlink(&mut self, entry: &EntryInfo, relative: &Path) -> io::Result<()> {
        let target = link_target(entry)?;
        let path = placement::unique_path(&self.create_parent(relative)?);
        platform::create_symlink(target, &path)?;
        self.note_created(&path);
        self.created_links.push(CreatedLink {
            path,
            relative: relative.to_path_buf(),
            target: target.to_vec(),
        });
        Ok(())
    }

    /// Windows build: creates nothing, because links need developer mode or admin rights and Unix targets are
    /// meaningless here. The skipped link is counted in the safety report.
    #[cfg(windows)]
    #[allow(clippy::unnecessary_wraps)] // same signature as the Unix version
    pub(super) fn make_symlink(&mut self, _entry: &EntryInfo, _relative: &Path) -> io::Result<()> {
        self.report.skipped_symlinks += 1;
        Ok(())
    }

    /// Creates a hardlink and returns its path. Hardlinks point to an already extracted file of the same archive.
    pub(super) fn make_hardlink(&mut self, entry: &EntryInfo, relative: &Path) -> Result<PathBuf, LinkFailure> {
        let raw = link_target(entry)?;
        // Decoded like entry names, so a target maps to the same name as the entry it points at. Asking here
        // would prompt a second time; an undecided target falls back to lossy UTF-8.
        let target = self
            .decode_known(raw)
            .unwrap_or_else(|| String::from_utf8_lossy(raw).into_owned());
        // The target is sanitized and mapped like any entry path, so `../` and absolute paths cannot leave.
        let Some(sanitized) = safe_paths::sanitize(&target) else {
            return Err(LinkFailure::Refused("Link points outside the archive".to_string()));
        };
        self.note_rewritten(&target);
        let mapped = self.map_top_level(&sanitized);
        let mapped = self.link_sources.locate(mapped);
        // `existing_in_parent` checks every folder on the way without creating any. A plain `join` would let an
        // earlier symlink entry (`door -> ~/.ssh`) route the link to a file outside the work folder.
        let source = match safe_paths::existing_in_parent(self.root, &mapped) {
            Err(error) if error.kind() == io::ErrorKind::NotADirectory => {
                return Err(LinkFailure::Refused(error.to_string()));
            }
            other => other?,
        };
        // `symlink_metadata` does not follow the last component: a symlink is refused instead of being linked to.
        if !fs::symlink_metadata(&source)?.is_file() {
            return Err(LinkFailure::Refused("Link target is not a file".to_string()));
        }
        let path = placement::unique_path(&self.create_parent(relative)?);
        fs::hard_link(source, &path)?;
        self.note_created(&path);
        self.link_sources.record_name(relative, &path);
        Ok(path)
    }

    /// Writes the content that came with a hardlink entry. In "newc" cpio archives only the last link of a file
    /// carries it, so the file and all its links are still empty at this point. If the content cannot be
    /// written, the link is removed again.
    pub(super) fn fill_hardlink(
        &mut self,
        reader: &mut ArchiveReader,
        entry: &EntryInfo,
        path: &Path,
        link: &JobLink,
    ) -> Result<(), String> {
        let filled = self.fill_linked_file(reader, entry, path, link);
        if filled.is_err() {
            let _ = fs::remove_file(path);
            self.forget_created(path);
        }
        filled
    }

    /// Fills the file behind the hardlink at `path`. Only an empty file that this job created is written to; a file
    /// that already has content of the declared size is left alone, because the entry just repeats it.
    fn fill_linked_file(
        &mut self,
        reader: &mut ArchiveReader,
        entry: &EntryInfo,
        path: &Path,
        link: &JobLink,
    ) -> Result<(), String> {
        let described = |error: io::Error| error.to_string();
        // The link was just created, but another program could have swapped it for a symlink since.
        let file = platform::open_for_writing(path).map_err(described)?;
        let length = file.metadata().map_err(described)?.len();
        if length == entry.content_size {
            return Ok(());
        }
        // Checked on the open file: the name could belong to a file the user made in the meantime.
        if length > 0 || !self.link_sources.is_own_empty_file(&file) {
            return Err("Link content does not match the file it points to".to_string());
        }
        let shared = file.try_clone().map_err(described)?;
        let item = path.strip_prefix(self.root).unwrap_or(path).to_string_lossy();
        match self.fill_file(reader, file, &item, link) {
            Ok(file) => {
                self.finish_file(&file, path, entry);
                Ok(())
            }
            Err(message) => {
                // The other links share the partial content; empty is recognizably broken, half a file is not.
                let _ = shared.set_len(0);
                Err(format!("{message} (other links to this file stay empty)"))
            }
        }
    }

    /// Counts the symlinks of this job that lead outside the items it created. Runs after the last entry, so
    /// chains (`s -> .`, then `t -> s/../x`) and renamed top-level names are seen as they really are on disk.
    /// A link that resolves to the work folder itself counts as inside when the folder becomes the result
    /// (temporary folder), and as outside when it is the user's own destination (direct mode).
    /// Known gap: a dangling link has no real destination, so only its text is judged; a dangling chain through
    /// another link (`a -> b`, `b -> ../x`, nothing at `../x`) can be missed.
    /// Returns `Cancelled` if the user cancelled while counting.
    pub(super) fn count_outside_links(&mut self, link: &JobLink) -> Result<(), ExtractError> {
        let root = fs::canonicalize(self.root).unwrap_or_else(|_| self.root.to_path_buf());
        let inside: HashSet<&OsStr> = self.created.names().map(OsString::as_os_str).collect();
        let mut outside = 0u64;
        for (index, created) in self.created_links.iter().enumerate() {
            if index % CANCEL_CHECK_INTERVAL == 0 && link.cancelled() {
                return Err(ExtractError::Cancelled);
            }
            let leads_inside = match fs::canonicalize(&created.path) {
                Ok(resolved) => resolved_inside(&resolved, &root, &inside, !self.rename_conflicts),
                // A dangling link has no real destination yet; its text is all there is to judge.
                Err(_) => !safety::link_points_outside(&created.relative, &created.target),
            };
            outside += u64::from(!leads_inside);
        }
        self.report.outside_links += outside;
        Ok(())
    }

    /// Creates every folder above `relative` and returns the path of `relative` itself. The first folder,
    /// if it is new, is recorded as created by this job.
    pub(super) fn create_parent(&mut self, relative: &Path) -> io::Result<PathBuf> {
        let parent = self.create_directories(relative.parent().unwrap_or(Path::new("")))?;
        Ok(parent.join(relative.file_name().unwrap_or_default()))
    }

    /// Creates every folder of `relative` (see `safe_paths::real_directory`). The top-level folder counts as
    /// created by this job only if it did not exist before; one that was already there is not ours.
    pub(super) fn create_directories(&mut self, relative: &Path) -> io::Result<PathBuf> {
        let first = relative.iter().next().map(|part| self.root.join(part));
        let existed = first.as_ref().is_some_and(|path| fs::symlink_metadata(path).is_ok());
        let result = safe_paths::real_directory(self.root, relative);
        // Also after an error: the first folder may have been made before a deeper one failed.
        if let (Some(first), false) = (first, existed) {
            self.note_created(&first);
        }
        result
    }

    /// Records an item created directly in the work folder, with its identity right after creation.
    /// Anything deeper is covered by its top-level folder.
    pub(super) fn note_created(&mut self, path: &Path) {
        if path.parent() != Some(self.root) {
            return;
        }
        if let (Some(name), Ok(identity)) = (path.file_name(), platform::identity(path)) {
            self.created.record(name.to_os_string(), identity);
        }
    }

    /// Takes an item out of the created set because the job deleted it again (a partial file).
    pub(super) fn forget_created(&mut self, path: &Path) {
        if let (Some(name), true) = (path.file_name(), path.parent() == Some(self.root)) {
            self.created.forget(name);
        }
    }

    /// Removes every top-level item this job created and that is still the same file. Nothing else in the
    /// work folder is touched, whatever names the job picked for entries that never made it to disk.
    pub(super) fn remove_created_items(&self) {
        self.created.remove_from(self.root);
    }
}

/// True if `resolved` lies within the items of this job. `root_is_inside` decides for a link to the work
/// folder itself.
fn resolved_inside(resolved: &Path, root: &Path, inside: &HashSet<&OsStr>, root_is_inside: bool) -> bool {
    let Ok(rest) = resolved.strip_prefix(root) else {
        return false;
    };
    match rest.components().next() {
        Some(first) => inside.contains(first.as_os_str()),
        None => root_is_inside,
    }
}
