//! Review types.

use std::fmt;

use crate::core::time::{Day, Instant};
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

/// One swipe answer for a sort card (spec S6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// A rule on `topic`; `fallback` ranks it below a context hint.
    Work { topic: TopicId, fallback: bool },
    /// Not work, never exported, text kept.
    Hobby,
    /// Redacted at the sensor at once, scrubbed in the DB when the user leaves Sort.
    Blocked,
    /// Snoozed for [`SNOOZE_DAYS`](super::sort::SNOOZE_DAYS).
    Later,
}

impl Answer {
    /// `sort_answers.answer` value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Work { .. } => "work",
            Self::Hobby => "hobby",
            Self::Blocked => "blocked",
            Self::Later => "later",
        }
    }
}

/// What undoing a sort answer, or unblocking, did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UndoNote {
    /// Rule (or snooze) removed; nothing else to say.
    Undone,
    /// Rule removed, but text it already scrubbed stays gone.
    ScrubKept,
    /// The rule was edited after the answer: kept as it is, only the answer undone.
    RuleChanged,
}

/// What one batch undo removed, so the message can name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undone {
    /// A day lock: the day is open again.
    Unlocked(Day),
    /// A context hint (and its note).
    Hint,
    /// The end of a context hint: the hint runs again.
    HintEnd,
    /// Any other edit (reassign, insert, gap fill, backdated start or stop).
    Edit,
}

impl fmt::Display for Undone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unlocked(d) => write!(f, "unlocked {}", d.0),
            Self::Hint => write!(f, "hint removed"),
            Self::HintEnd => write!(f, "hint end undone"),
            Self::Edit => write!(f, "edit undone"),
        }
    }
}

/// The newest `sort_answers` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastAnswer {
    pub id: i64,
    pub blocked: bool,
    pub rule_id: Option<i64>,
    pub scrub_pending: bool,
    /// `(topic_id, flags, confirmed_at)` of the rule the answer overwrote.
    pub prior: Option<(Option<i64>, i64, i64)>,
    /// `sort_answers.answer`: `work`, `hobby`, `blocked` or `later`.
    pub answer: String,
    /// UTC unix ms.
    pub created_at: i64,
}

/// Every failure the review feature can report.
pub enum Error {
    Core(crate::core::error::Error),
    Tracking(tracking::Error),
    /// A range whose start is not before its end.
    Empty,
    /// A sort answer for something that is no card key.
    NotACard,
    /// The undo would unlock a day whose raw text already expired.
    UndoBlocked,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(e) => e.fmt(f),
            Self::Tracking(e) => e.fmt(f),
            Self::Empty => write!(f, "start must be before end"),
            Self::NotACard => write!(f, "not a sort card"),
            Self::UndoBlocked => write!(f, "cannot unlock: raw text already expired"),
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
            Self::Empty | Self::NotACard | Self::UndoBlocked => None,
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
