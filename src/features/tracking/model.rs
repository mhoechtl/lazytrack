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
}

/// One manual timer event as read from `events` (source = "manual").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimerEvent {
    pub seq: i64,
    pub at: Instant,
    pub kind: TimerKind,
}

/// Time on one topic. `end == None` means still running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimerInterval {
    pub topic: TopicId,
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
    /// `lt start` with no argument and no history.
    NoLastTopic,
    /// Typed text matched several topics by prefix; names listed.
    Ambiguous {
        typed: String,
        names: Vec<String>,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(e) => e.fmt(f),
            Self::NoLastTopic => write!(
                f,
                "no topic to resume: run `lt start <topic>`, e.g. `lt start acme`"
            ),
            Self::Ambiguous { typed, names } => {
                write!(f, "`{typed}` matches {}; type more", names.join(", "))
            }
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
