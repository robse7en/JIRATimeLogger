//! Editing unposted time: the entries behind an issue's Unposted total.
//!
//! Only finished, unposted segments can be edited. A running timer is still changing, and
//! posted time belongs to Jira, so neither is touched here.

use std::sync::Arc;

use chrono::{Duration, NaiveDate, NaiveTime, TimeZone, Timelike};
use thiserror::Error;

use super::model::{SegmentChange, SegmentOrigin};
use super::posting::{MAXIMUM_SECONDS, MINIMUM_SECONDS};
use crate::issue_key::IssueKey;
use crate::store::{SegmentRepo, StoreError};
use crate::time::local_to_utc;

/// Why an edit failed. Nothing was changed.
#[derive(Debug, Error)]
pub enum EntryError {
    /// The local database failed.
    #[error(transparent)]
    Store(StoreError),
    /// An entry was posted, or changed elsewhere, while it was being edited.
    #[error(
        "Some of this time was posted or changed in the meantime. Close Edit and open it again."
    )]
    Changed,
    /// An entry under a minute.
    #[error("An entry needs at least 1 minute. To remove it, use Delete instead.")]
    TooShort,
    /// An entry over a day.
    #[error("An entry can be at most 24 hours.")]
    TooLong,
}

impl From<StoreError> for EntryError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::AlreadyPosted => Self::Changed,
            other => Self::Store(other),
        }
    }
}

/// One finished, unposted entry, in local time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnpostedEntry {
    /// The segment's ID.
    pub id: i64,
    /// The local day it starts on. Posting uses this day.
    pub date: NaiveDate,
    /// The local start time, to the minute.
    pub start: NaiveTime,
    /// How long it is.
    pub seconds: i64,
    /// Timer or manual.
    pub origin: SegmentOrigin,
}

/// What to do with one entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryEdit {
    /// Set its local day, start time and length.
    Change {
        /// The segment's ID.
        id: i64,
        /// The local day.
        date: NaiveDate,
        /// The local start time.
        start: NaiveTime,
        /// The length.
        seconds: i64,
    },
    /// Remove it. Nothing on Jira changes, because it was never posted.
    Delete {
        /// The segment's ID.
        id: i64,
    },
}

/// Lists and edits an issue's unposted entries.
pub struct EntryService {
    segments: Arc<dyn SegmentRepo>,
}

impl EntryService {
    /// Creates the service.
    pub fn new(segments: Arc<dyn SegmentRepo>) -> Self {
        Self { segments }
    }

    /// The issue's finished, unposted entries, oldest first.
    pub fn entries<Tz: TimeZone>(
        &self,
        key: &IssueKey,
        zone: &Tz,
    ) -> Result<Vec<UnpostedEntry>, EntryError> {
        let entries = self
            .segments
            .unposted_for(key)?
            .into_iter()
            .filter_map(|segment| {
                let end = segment.end?;
                let local = segment.start.with_timezone(zone);
                Some(UnpostedEntry {
                    id: segment.id,
                    date: local.date_naive(),
                    start: local.time().with_second(0)?.with_nanosecond(0)?,
                    seconds: (end - segment.start).num_seconds(),
                    origin: segment.origin,
                })
            })
            .collect();
        Ok(entries)
    }

    /// Applies every edit, or none of them.
    pub fn apply<Tz: TimeZone>(&self, edits: &[EntryEdit], zone: &Tz) -> Result<(), EntryError> {
        let changes = edits
            .iter()
            .map(|edit| to_change(edit, zone))
            .collect::<Result<Vec<_>, _>>()?;
        self.segments.change_unposted(&changes)?;
        Ok(())
    }
}

fn to_change<Tz: TimeZone>(edit: &EntryEdit, zone: &Tz) -> Result<SegmentChange, EntryError> {
    match *edit {
        EntryEdit::Delete { id } => Ok(SegmentChange::Delete { id }),
        EntryEdit::Change {
            id,
            date,
            start,
            seconds,
        } => {
            if seconds < MINIMUM_SECONDS {
                return Err(EntryError::TooShort);
            }
            if seconds > MAXIMUM_SECONDS {
                return Err(EntryError::TooLong);
            }
            let start = local_to_utc(date, start, zone);
            Ok(SegmentChange::Move {
                id,
                start,
                end: start + Duration::seconds(seconds),
            })
        }
    }
}
