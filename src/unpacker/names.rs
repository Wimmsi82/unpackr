//! Entry names: decoding the stored bytes, sanitizing, and mapping top-level names to free ones on disk.

use std::path::{Path, PathBuf};

use super::Unpacker;
use crate::encoding;
use crate::extract::ExtractError;
use crate::formats;
use crate::libarchive::{ArchiveReader, EntryInfo};
use crate::placement;
use crate::queue::{Answer, JobLink, Prompt};
use crate::safe_paths;
use crate::safety;

impl Unpacker<'_> {
    /// Target path of an entry relative to the work folder. `None` for entries that are skipped.
    pub(super) fn target_path(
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
        let relative = safe_paths::sanitize(&name);
        self.note_rewritten(&name);
        Ok(relative.map(|relative| self.map_top_level(&relative)))
    }

    /// Counts a name that sanitizing changes. Finder's metadata folder is skipped without comment: it is not
    /// what the user unpacked. Decided on the name as stored, before sanitizing hides what the archive asked for.
    pub(super) fn note_rewritten(&mut self, name: &str) {
        if safety::name_was_rewritten(name) && !safe_paths::is_finder_metadata(name) {
            self.report.rewritten_paths += 1;
        }
    }

    /// Decodes a stored name without asking: ASCII, the fixed character set, or a confidently detected one.
    /// `None` if the user has to decide.
    pub(super) fn decode_known(&self, raw: &[u8]) -> Option<String> {
        // ASCII is identical in every supported character set, so no decision is needed.
        if raw.is_ascii() {
            return Some(String::from_utf8_lossy(raw).into_owned());
        }
        let fixed = self.settings.filename_encoding.or(self.chosen_encoding);
        if let Some(text) = fixed.and_then(|id| encoding::decode(raw, id)) {
            return Some(text);
        }
        let detection = encoding::detect(raw);
        let confident = detection.confidence * 100.0 >= f32::from(self.settings.detection_threshold);
        confident.then(|| encoding::decode(raw, detection.encoding)).flatten()
    }

    /// Decodes an entry name: without asking where possible, otherwise after asking.
    fn decode_name(&mut self, raw: &[u8], link: &JobLink) -> Result<String, ExtractError> {
        if let Some(text) = self.decode_known(raw) {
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

    /// Picks the on-disk name of the top-level item and, when extracting directly, avoids taken names. Only
    /// picks: whether the job really creates something there is recorded when it happens (`note_created`).
    /// Returns the path to use.
    pub(super) fn map_top_level(&mut self, relative: &Path) -> PathBuf {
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
            mapped
        };
        Path::new(&mapped).join(parts.as_path())
    }
}
