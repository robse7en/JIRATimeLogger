//! Timers: starting, stopping, single or multiple mode, and recovering after a crash.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use thiserror::Error;

use super::model::{Segment, TimerMode};
use crate::issue_key::IssueKey;
use crate::store::{SegmentRepo, SettingsRepo, StoreError, TaskRepo};
use crate::time::Clock;

/// Setting keys used by [`TimerService`].
pub mod keys {
    /// `single` or `multiple`.
    pub const TIMER_MODE: &str = "timer.mode";
    /// The last time the app was known to be running (UTC), written every half minute.
    pub const LAST_ALIVE: &str = "app.last_alive_utc";
}

/// Why a timer action failed.
#[derive(Debug, Error)]
pub enum TimerError {
    /// The local database failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// Switching to single mode needs at most one running timer.
    #[error("{running} timers are running. Stop all but one, then switch to single mode.")]
    TooManyRunning {
        /// How many are running.
        running: usize,
    },
}

/// Timers that were running when the app last stopped without quitting (a crash, a power cut,
/// or Windows ending the app).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interruption {
    /// The segments still open.
    pub segments: Vec<Segment>,
    /// The last time the app was known to be running, if ever recorded.
    pub last_alive: Option<DateTime<Utc>>,
}

/// What to do with interrupted timers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryChoice {
    /// Keep them running: the time since is counted.
    KeepRunning,
    /// Stop them when the app was last seen running.
    StopAtLastAlive,
    /// Delete the interrupted segments.
    Discard,
}

/// Starts and stops timers. Each running timer is an open segment, so its time is saved as it
/// starts, not when it stops: a crash loses nothing.
pub struct TimerService {
    segments: Arc<dyn SegmentRepo>,
    tasks: Arc<dyn TaskRepo>,
    settings: Arc<dyn SettingsRepo>,
    clock: Arc<dyn Clock>,
}

impl TimerService {
    /// Creates the service.
    pub fn new(
        segments: Arc<dyn SegmentRepo>,
        tasks: Arc<dyn TaskRepo>,
        settings: Arc<dyn SettingsRepo>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            segments,
            tasks,
            settings,
            clock,
        }
    }

    /// The current mode.
    pub fn mode(&self) -> Result<TimerMode, StoreError> {
        Ok(self
            .settings
            .get(keys::TIMER_MODE)?
            .map(|value| TimerMode::parse(&value))
            .unwrap_or_default())
    }

    /// Changes the mode. Switching to single fails while several timers run, so no running
    /// timer is stopped without the user choosing it.
    pub fn set_mode(&self, mode: TimerMode) -> Result<(), TimerError> {
        let running = self.segments.running()?.len();
        if mode == TimerMode::Single && running > 1 {
            return Err(TimerError::TooManyRunning { running });
        }
        self.settings
            .set_many(&[(keys::TIMER_MODE, mode.as_str())])?;
        Ok(())
    }

    /// The running timers, oldest first.
    pub fn running(&self) -> Result<Vec<Segment>, StoreError> {
        self.segments.running()
    }

    /// Starts the issue's timer. In single mode the running timer stops at the same instant,
    /// so no time falls between them. Starting a running timer does nothing.
    pub fn start(&self, key: &IssueKey) -> Result<(), TimerError> {
        let now = self.clock.now();
        let running = self.segments.running()?;
        if running.iter().any(|segment| &segment.issue_key == key) {
            return Ok(());
        }
        if self.mode()? == TimerMode::Single {
            for segment in &running {
                self.segments.stop(&segment.issue_key, now)?;
            }
        }
        self.segments.start(key, now)?;
        self.tasks.touch_used(key, now)?;
        Ok(())
    }

    /// Stops the issue's timer, if it's running.
    pub fn stop(&self, key: &IssueKey) -> Result<(), TimerError> {
        self.segments.stop(key, self.clock.now())?;
        Ok(())
    }

    /// Starts the timer if it's stopped, stops it if it's running. Returns whether it now runs.
    pub fn toggle(&self, key: &IssueKey) -> Result<bool, TimerError> {
        let running = self
            .segments
            .running()?
            .iter()
            .any(|segment| &segment.issue_key == key);
        if running {
            self.stop(key)?;
        } else {
            self.start(key)?;
        }
        Ok(!running)
    }

    /// Stops every running timer, as Quit does. Returns how many were stopped.
    pub fn stop_all(&self) -> Result<usize, TimerError> {
        let now = self.clock.now();
        let running = self.segments.running()?;
        for segment in &running {
            self.segments.stop(&segment.issue_key, now)?;
        }
        Ok(running.len())
    }

    /// Records that the app is running. Call it every half minute.
    pub fn heartbeat(&self) -> Result<(), StoreError> {
        let now = self.clock.now().to_rfc3339();
        self.settings.set_many(&[(keys::LAST_ALIVE, &now)])
    }

    /// Timers left running by a crash. Call it at startup, before the first heartbeat.
    ///
    /// Quit stops every timer, so any segment still open at startup was interrupted.
    pub fn interrupted(&self) -> Result<Option<Interruption>, StoreError> {
        let segments = self.segments.running()?;
        if segments.is_empty() {
            return Ok(None);
        }
        let last_alive = self
            .settings
            .get(keys::LAST_ALIVE)?
            .and_then(|text| DateTime::parse_from_rfc3339(&text).ok())
            .map(|instant| instant.with_timezone(&Utc));
        Ok(Some(Interruption {
            segments,
            last_alive,
        }))
    }

    /// Applies the user's choice to the interrupted timers.
    pub fn recover(
        &self,
        interruption: &Interruption,
        choice: RecoveryChoice,
    ) -> Result<(), StoreError> {
        for segment in &interruption.segments {
            match choice {
                RecoveryChoice::KeepRunning => {}
                RecoveryChoice::StopAtLastAlive => {
                    // Without a heartbeat on record, the segment's start is the only safe end.
                    let end = interruption.last_alive.unwrap_or(segment.start);
                    self.segments.end_segment(segment.id, end)?;
                }
                RecoveryChoice::Discard => self.segments.delete_unposted(segment.id)?,
            }
        }
        Ok(())
    }
}
