//! Review types.

use std::fmt;

use crate::core::time::Instant;
use crate::features::tracking::{self, Slot, TopicId};

/// A closed stretch of time spent on one slot, after overrides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub what: Slot,
    pub start: Instant,
    pub end: Instant,
}

/// What an override puts over its range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Topic(TopicId),
    /// Puts the timer on this topic over the range, as if it had run there: agent time
    /// in the range is kept (see `attribution`). Written by `start --at` and TUI insert.
    Timer(TopicId),
    Break,
    Delete,
    /// Removes agent-only time in the range (see `attribution`); timer spans are untouched.
    DropAgent,
}

impl Action {
    #[must_use]
    pub fn of(slot: Slot) -> Self {
        match slot {
            Slot::Topic(t) => Self::Topic(t),
            Slot::Break => Self::Break,
        }
    }
}

/// One stored override row. A newer batch (then higher `id`) wins on overlap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Override {
    pub id: i64,
    pub start: Instant,
    pub end: Instant,
    pub action: Action,
    /// Undo batch (`batches.id`); newer batches have higher ids.
    pub batch: i64,
}

/// Every failure the review feature can report.
pub enum Error {
    Core(crate::core::error::Error),
    Tracking(tracking::Error),
    /// A range whose start is not before its end.
    Empty,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(e) => e.fmt(f),
            Self::Tracking(e) => e.fmt(f),
            Self::Empty => write!(f, "start must be before end"),
        }
    }
}

/// `main` prints `Debug`; show the readable message instead.
impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Core(e) => Some(e),
            Self::Tracking(e) => Some(e),
            Self::Empty => None,
        }
    }
}

impl From<crate::core::error::Error> for Error {
    fn from(e: crate::core::error::Error) -> Self {
        Self::Core(e)
    }
}

impl From<tracking::Error> for Error {
    fn from(e: tracking::Error) -> Self {
        Self::Tracking(e)
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Core(e.into())
    }
}

impl From<jiff::Error> for Error {
    fn from(e: jiff::Error) -> Self {
        Self::Core(e.into())
    }
}
