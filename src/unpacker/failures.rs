//! Turning libarchive and I/O failures into user-facing errors, and the prompt for a failed entry.

use std::path::Path;

use super::Unpacker;
use crate::extract::ExtractError;
use crate::queue::{Answer, JobLink, Prompt};

/// True if a libarchive message reports encryption that cannot be handled by a passphrase,
/// for example encrypted headers or an unsupported cipher.
fn unsupported_encryption(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("encrypt") && !lower.contains("passphrase")
}

impl Unpacker<'_> {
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
    pub(super) fn fatal(&self, message: &str, while_opening: bool) -> ExtractError {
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

    /// Handles a read error that ends the archive early, for example a truncated file. What is on disk is intact, so
    /// the user decides whether to keep it; if there is nothing to keep, the job fails. No question if the user
    /// has just accepted this damage (`already_reported`: the content of the last entry failed too) or chose
    /// "apply to all" before.
    pub(super) fn reading_failed(
        &mut self,
        message: &str,
        already_reported: bool,
        link: &JobLink,
    ) -> Result<(), ExtractError> {
        let nothing_to_keep = self.created.names().next().is_none();
        if nothing_to_keep || unsupported_encryption(message) {
            return Err(self.fatal(message, self.report.entries == 0));
        }
        self.had_errors = true;
        if already_reported || self.ignore_errors {
            return Ok(());
        }
        let text = format!(
            "“{}” is damaged and cannot be read any further: {message}. Continue to keep the items extracted so far.",
            self.archive_name()
        );
        match link.ask(Prompt::EntryError { message: text }) {
            Answer::Continue { .. } => Ok(()),
            _ => Err(ExtractError::Cancelled),
        }
    }

    /// Handles a failed entry: unsupported encryption aborts the job; other errors are counted and, unless
    /// "apply to all" was chosen, the user decides whether to continue.
    pub(super) fn entry_failed(&mut self, relative: &Path, message: &str, link: &JobLink) -> Result<(), ExtractError> {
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
}
