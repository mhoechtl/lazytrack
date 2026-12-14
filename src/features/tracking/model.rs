//! Tracking types.

use std::fmt;

use crate::core::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TopicId(pub i64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Topic {
    pub id: TopicId,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerKind {
    Start(TopicId),
    Stop,
    BreakStart,
    BreakEnd,
    /// A whole break recorded after the fact (`lazytrack break --for`), as one event so it
    /// never pairs with other break rows. The event's `at` is its start.
    Break {
        end: Instant,
    },
    /// Context hint (`h`, `lazytrack hint`): fallback and unsorted focus go to `topic`
    /// until it ends (see `logic::hint_spans`). `note_id` is the `notes` row it carries.
    Hint {
        topic: TopicId,
        note_id: Option<i64>,
    },
    /// Ends the open hint (End hint in the `h` modal, `lazytrack hint --end`).
    HintEnd,
}

/// One context hint over `[start, end)`; `id` is its `manual_events` row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HintSpan {
    pub id: i64,
    pub start: Instant,
    pub end: Instant,
    pub topic: TopicId,
    pub note_id: Option<i64>,
}

/// What an interval was spent on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Topic(TopicId),
    Break,
}

/// A free-text remark attached to a moment (`kind = "note"`).
/// Printed only by `lazytrack report`; never logged or sent anywhere.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub seq: i64,
    pub at: Instant,
    pub text: String,
    /// The hint event carrying this note, if any: it goes to the hinted blocks
    /// (`compose::attach_notes`), not to the row at its time.
    pub hint: Option<i64>,
}

/// One manual timer event as read from `events` (source = "manual").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimerEvent {
    pub seq: i64,
    pub at: Instant,
    pub kind: TimerKind,
}

/// Time on one topic or a break. `end == None` means still running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimerInterval {
    pub what: Slot,
    pub start: Instant,
    pub end: Option<Instant>,
}

impl TimerInterval {
    /// The end, or `now` while running.
    #[must_use]
    pub fn effective_end(&self, now: Instant) -> Instant {
        self.end.unwrap_or(now)
    }
}

/// Every failure the tracking feature can report.
pub enum Error {
    Core(crate::core::error::Error),
    /// `lazytrack start` with no argument and no history.
    NoLastTopic,
    /// Typed text matched several topics by prefix; names listed.
    Ambiguous {
        typed: String,
        names: Vec<String>,
    },
    /// `--at` value that is not a clock time.
    BadTime(String),
    /// Insert text that is not `HH:MM-HH:MM topic`.
    BadInsert(String),
    /// `--for` value that is not a usable duration.
    BadDuration(String),
    /// Ending a break at a time before it started.
    BeforeBreakStart,
    /// A recorded break would end after now.
    Future,
    /// `lazytrack break --for` while a break is open.
    AlreadyOnBreak,
    /// `lazytrack note` with no text.
    EmptyNote,
    /// `lazytrack hint --end` with no hint active.
    NoHint,
    /// `lazytrack hint` with no topic.
    NoHintTopic,
    /// Ending the timer at a time after now.
    FutureEnd,
    /// `start --at` later than now.
    StartFuture,
    /// A past clock time (`break --at`, `note --at`, insert) later than now.
    TimeFuture,
    /// `start --at` before the previous tracking day's start.
    StartTooEarly,
    /// Ending the timer at or before its start.
    BeforeStart,
    /// Ending the timer while none runs.
    NotRunning,
    /// Renaming a topic to an empty name.
    EmptyName,
    /// No topic has this name.
    NoSuchTopic(String),
    /// Renaming onto another topic's name without confirming the merge.
    NameTaken(String),
    /// Renaming a merged-away topic, or onto a name merged into the topic itself.
    MergedInto {
        name: String,
        into: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(e) => e.fmt(f),
            Self::NoLastTopic => write!(
                f,
                "no topic to resume: run `lazytrack start <topic>`, e.g. `lazytrack start acme`"
            ),
            Self::Ambiguous { typed, names } => {
                write!(f, "`{typed}` matches {}; type more", names.join(", "))
            }
            Self::BadTime(t) => write!(f, "`{t}` is not a time; use HH:MM, e.g. 12:15"),
            Self::BadInsert(t) => {
                write!(f, "`{t}` is not HH:MM-HH:MM topic, e.g. 10:00-11:00 acme")
            }
            Self::BadDuration(t) => {
                write!(f, "`{t}` is not a duration; use e.g. 30m or 1h15m")
            }
            Self::BeforeBreakStart => write!(f, "a break cannot end before it started"),
            Self::Future => write!(f, "that break would end in the future"),
            Self::AlreadyOnBreak => {
                write!(f, "already on break; run `lazytrack break` to end it")
            }
            Self::EmptyNote => write!(f, "note text is empty: `lazytrack note fixed login bug`"),
            Self::NoHint => write!(f, "no hint active"),
            Self::NoHintTopic => write!(f, "name a topic: `lazytrack hint acme`"),
            Self::FutureEnd => write!(f, "the timer cannot end in the future"),
            Self::StartFuture => write!(f, "cannot start in the future"),
            Self::TimeFuture => write!(f, "that time is later than now"),
            Self::StartTooEarly => {
                write!(f, "cannot start before the previous day began")
            }
            Self::BeforeStart => write!(f, "the timer cannot end before it started"),
            Self::NotRunning => write!(f, "no timer running"),
            Self::EmptyName => write!(f, "the new topic name is empty"),
            Self::NoSuchTopic(n) => write!(f, "no topic named `{n}`"),
            Self::MergedInto { name, into } => {
                write!(
                    f,
                    "`{name}` was merged into `{into}`; rename `{into}` instead"
                )
            }
            Self::NameTaken(n) => write!(
                f,
                "`{n}` exists; not renamed. Run it in a terminal and answer y to merge"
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
            _ => None,
        }
    }
}

impl From<crate::core::error::Error> for Error {
    fn from(e: crate::core::error::Error) -> Self {
        Self::Core(e)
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
