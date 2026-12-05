//! Report types.

use std::fmt;

use crate::core::time::Day;
use crate::features::{review, tracking};

/// Time on one topic for one day.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopicTotal {
    pub topic: String,
    pub seconds: i64,
    /// The day's notes on this topic in time order, then its distinct branch notes,
    /// joined with `; `.
    pub description: String,
}

/// A note derived from the branch an agent worked on (see `compose::branch_notes`),
/// filed under its session's topic. Never stored: rebuilt from `agent_turns.branch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopicNote {
    pub day: Day,
    /// Start of the first turn that gave this note.
    pub at: crate::core::time::Instant,
    /// `None`: an unsorted session.
    pub topic_id: Option<i64>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayReport {
    pub day: Day,
    /// Seconds descending, then name.
    pub topics: Vec<TopicTotal>,
    pub break_seconds: i64,
    /// Exact seconds no timer claimed but an agent did; included in topic totals.
    pub agent_only_seconds: i64,
    /// Exact topic seconds before rounding.
    pub tracked_seconds: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Md,
    Csv,
}

/// Which days a report covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Range {
    Day(Day),
    /// The Monday starting the week.
    Week(Day),
}

/// Every failure the report feature can report.
pub enum Error {
    Core(crate::core::error::Error),
    Tracking(tracking::Error),
    Review(review::Error),
    /// A range argument that is not a day.
    BadRange(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(e) => e.fmt(f),
            Self::Tracking(e) => e.fmt(f),
            Self::Review(e) => e.fmt(f),
            Self::BadRange(t) => write!(
                f,
                "`{t}` is not a day; use today, yesterday, week or 2026-03-09"
            ),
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
            Self::Review(e) => Some(e),
            Self::BadRange(_) => None,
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

impl From<review::Error> for Error {
    fn from(e: review::Error) -> Self {
        Self::Review(e)
    }
}

impl From<jiff::Error> for Error {
    fn from(e: jiff::Error) -> Self {
        Self::Core(e.into())
    }
}
