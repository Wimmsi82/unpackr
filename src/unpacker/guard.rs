//! The archive-bomb guard: asks the user before the output grows far past the archive size or the
//! number of entries explodes, and asks again for every further tenfold growth after a "Continue".

use super::Unpacker;
use crate::extract::ExtractError;
use crate::queue::{Answer, JobLink, Prompt};
use crate::safety::{ExpansionCause, ExpansionLimit};

/// Where the guard stands for one job.
#[derive(Default)]
pub(super) struct BombState {
    /// Size of the output including holes and declared lengths; the guard judges this, not written bytes.
    pub(super) logical_bytes: u64,
    /// Logical size at the user's last "Continue" on the size question; `None` while not asked yet.
    size_answered_at: Option<u64>,
    entries_asked: bool,
    /// Set when the user stopped a suspected archive bomb.
    pub(super) refused: bool,
}

impl Unpacker<'_> {
    /// Checks the logical output size `logical` (written bytes, holes and declared lengths) against the limit.
    /// Returns an error to abort the current file if the user stops; `unpack` then turns it into a cancel.
    pub(super) fn guard_size(&mut self, logical: u64, link: &JobLink) -> Result<(), String> {
        let due = match self.bomb.size_answered_at {
            None => self.limit.exceeded(logical, self.archive_size),
            Some(answered_at) => ExpansionLimit::regrown(logical, answered_at),
        };
        if !due {
            return Ok(());
        }
        if self.ask_expansion(ExpansionCause::Size, logical, link) {
            self.bomb.size_answered_at = Some(logical);
            return Ok(());
        }
        Err("Cancelled".to_string())
    }

    /// Asks once when the archive has more entries than the limit. Stopping removes what this job created.
    pub(super) fn guard_entries(&mut self, link: &JobLink) -> Result<(), ExtractError> {
        if self.bomb.entries_asked || self.report.entries <= self.limit.max_entries {
            return Ok(());
        }
        self.bomb.entries_asked = true;
        if self.ask_expansion(ExpansionCause::Entries, self.bomb.logical_bytes, link) {
            return Ok(());
        }
        Err(self.refuse_expansion())
    }

    /// Shows the archive-bomb question. Returns true if the user continues; a stop is remembered.
    fn ask_expansion(&mut self, cause: ExpansionCause, written: u64, link: &JobLink) -> bool {
        let prompt = Prompt::LargeExpansion {
            cause,
            written,
            archive: self.archive_size,
            entries: self.report.entries,
        };
        let allowed = matches!(link.ask(prompt), Answer::Continue { .. });
        self.bomb.refused |= !allowed;
        allowed
    }

    /// Ends the job after the user stopped a suspected bomb. In direct mode nothing else would clean up, so the
    /// items this job created are removed here. Returns the `Cancelled` error for `unpack`.
    pub(super) fn refuse_expansion(&self) -> ExtractError {
        self.remove_created_items();
        ExtractError::Cancelled
    }
}
