//! Split files: volumes without an archive format are joined byte for byte instead of extracted.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

use super::{progress_fraction, Summary, Unpacker, COPY_BUFFER_SIZE};
use crate::extract::ExtractError;
use crate::formats;
use crate::platform;
use crate::queue::JobLink;
use crate::safe_paths;

impl Unpacker<'_> {
    /// Joins the volumes of a split file in order.
    /// This deliberately bypasses libarchive: there, the content of small volumes arrived twice.
    pub(super) fn join_volumes(mut self, link: &JobLink) -> Result<Summary, ExtractError> {
        let name = formats::archive_base_name(&self.volumes[0]);
        let relative = self.map_top_level(Path::new(&name));
        let joined = self.copy_volumes(&relative, link);
        if link.cancelled() {
            return Err(ExtractError::Cancelled);
        }
        joined.map_err(|error| self.fatal(&error.to_string(), false))?;
        // A joined split file is one plain file, so the report is trivial.
        self.report.entries = 1;
        self.report.written_bytes = self.archive_size;
        Ok(self.into_summary())
    }

    /// Appends every volume to a new file at `relative`. On cancel the partial file is removed.
    fn copy_volumes(&mut self, relative: &Path, link: &JobLink) -> io::Result<()> {
        let (mut file, path) = safe_paths::create_new_file(&self.create_parent(relative)?)?;
        self.note_created(&path);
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
                    self.forget_created(&path);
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
            platform::apply_origin_mark(&file, &path, value);
        }
        Ok(())
    }
}
