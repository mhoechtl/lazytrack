//! Tidied-day types. Every text field is [`UserText`], which only topic names and user
//! notes can build, so no raw activity (titles, URLs, cwd, prompts) can be stored in or
//! printed from a [`TidyDay`].

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::core::time::{Day, Instant};
use crate::features::agent::SessionRow;
use crate::features::attribution::Block;
use crate::features::tracking::Note;
use crate::features::{report, retention, review};

/// Text a user typed: a topic name or a note. The field is private; the only
/// constructors are [`UserText::topic`], [`UserText::note`] and
/// [`UserText::branch_note`] (plus [`UserText::joined`], which only combines
/// existing values). `Deserialize` exists for reading a frozen day back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UserText(String);

impl UserText {
    /// A topic name.
    #[must_use]
    pub(crate) fn topic(name: &str) -> Self {
        Self(name.to_owned())
    }

    /// A note the user wrote.
    #[must_use]
    pub(crate) fn note(note: &Note) -> Self {
        Self(note.text.clone())
    }

    /// An already-derived branch note (D38, the text reports show), never a raw branch.
    #[must_use]
    pub(crate) fn branch_note(text: &str) -> Self {
        Self(text.to_owned())
    }

    /// Existing texts joined with `; `, as report descriptions are. `None` when empty.
    #[must_use]
    pub fn joined<'a>(parts: impl IntoIterator<Item = &'a UserText>) -> Option<Self> {
        let texts: Vec<&str> = parts.into_iter().map(UserText::as_str).collect();
        (!texts.is_empty()).then(|| Self(texts.join("; ")))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for UserText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Everything [`tidy`](super::logic::tidy) reads for one day. Gathered by the service.
#[derive(Clone, Debug)]
pub struct TidyInput {
    pub day: Day,
    pub blocks: Vec<Block>,
    pub breaks: Vec<(Instant, Instant)>,
    /// Detected idle spans (plan 03 `away_intervals`).
    pub away: Vec<(Instant, Instant)>,
    /// Agent-only rows per Claude session (plan 01 `agent::session_rows`).
    pub sessions: Vec<SessionRow>,
    pub branch_notes: Vec<(Instant, Instant, UserText)>,
    pub notes: Vec<Note>,
    pub names: Vec<(i64, UserText)>,
    /// Tentative meetings `(start, end, topic)` (plan 05); empty before it lands.
    pub guesses: Vec<(Instant, Instant, i64)>,
    pub round_minutes: u32,
    pub min_minutes: u32,
}

/// One day, tidied: rows in time order plus exact and rounded totals.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TidyDay {
    #[serde(with = "day_serde")]
    pub day: Day,
    pub rows: Vec<Row>,
    pub topics: Vec<TopicShare>,
    /// Exact.
    pub break_seconds: i64,
    /// Exact; also counted in each topic's total.
    pub agent_only_seconds: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    #[serde(with = "instant_serde")]
    pub start: Instant,
    #[serde(with = "instant_serde")]
    pub end: Instant,
    pub kind: RowKind,
    /// Rounded; per topic these sum to [`TopicShare::seconds`].
    pub seconds: i64,
    pub exact_seconds: i64,
    pub note: Option<UserText>,
    /// Exact seconds of this row's agent parts inside idle or break spans.
    pub agent_in_gap_seconds: i64,
    /// The agent-only blocks of an `AgentOnly` row; empty otherwise.
    #[serde(with = "pairs_serde")]
    pub parts: Vec<(Instant, Instant)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RowKind {
    Topic { id: Option<i64>, name: UserText },
    AgentOnly { id: Option<i64>, name: UserText },
    Break,
    Gap,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopicShare {
    pub id: Option<i64>,
    pub name: UserText,
    /// Rounded.
    pub seconds: i64,
    pub exact_seconds: i64,
    pub permille: u16,
}

/// An [`Instant`] as its UTC timestamp and its offset in seconds.
#[derive(Serialize, Deserialize)]
struct Wire {
    utc: String,
    offset: i32,
}

impl From<Instant> for Wire {
    fn from(i: Instant) -> Self {
        Self {
            utc: i.utc.to_string(),
            offset: i.offset.seconds(),
        }
    }
}

impl TryFrom<Wire> for Instant {
    type Error = jiff::Error;
    fn try_from(w: Wire) -> Result<Self, jiff::Error> {
        Ok(Instant {
            utc: w.utc.parse()?,
            offset: jiff::tz::Offset::from_seconds(w.offset)?,
        })
    }
}

mod instant_serde {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::{Instant, Wire};

    pub fn serialize<S: Serializer>(i: &Instant, s: S) -> Result<S::Ok, S::Error> {
        Wire::from(*i).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Instant, D::Error> {
        Instant::try_from(Wire::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

mod pairs_serde {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::{Instant, Wire};

    pub fn serialize<S: Serializer>(v: &[(Instant, Instant)], s: S) -> Result<S::Ok, S::Error> {
        let wire: Vec<(Wire, Wire)> = v.iter().map(|&(a, b)| (a.into(), b.into())).collect();
        wire.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Vec<(Instant, Instant)>, D::Error> {
        Vec::<(Wire, Wire)>::deserialize(d)?
            .into_iter()
            .map(|(a, b)| Ok((Instant::try_from(a)?, Instant::try_from(b)?)))
            .collect::<Result<_, jiff::Error>>()
            .map_err(serde::de::Error::custom)
    }
}

mod day_serde {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::Day;

    #[allow(clippy::trivially_copy_pass_by_ref)] // serde `with` signature
    pub fn serialize<S: Serializer>(d: &Day, s: S) -> Result<S::Ok, S::Error> {
        d.0.to_string().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Day, D::Error> {
        let text = String::deserialize(d)?;
        text.parse().map(Day).map_err(serde::de::Error::custom)
    }
}

/// Tidy errors. Messages carry no raw activity text.
pub enum Error {
    Core(crate::core::error::Error),
    Review(review::Error),
    /// The day is already locked.
    Locked,
    /// The day has not started yet: nothing to lock.
    Future,
    /// The undo would unlock a day whose raw text already expired.
    UndoBlocked,
    /// A locked day's stored copy cannot be read back.
    Frozen,
    /// The tidied days could not be written as JSON.
    Json,
    /// The range argument is not a day.
    Range(report::Error),
}

/// Said once after a lock, never asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockNote {
    /// The locked day is today: data may still arrive; `u` unlocks.
    Today,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(e) => e.fmt(f),
            Self::Review(e) => e.fmt(f),
            Self::Locked => write!(f, "day is already locked"),
            Self::Future => write!(f, "day has not started yet"),
            Self::UndoBlocked => write!(f, "cannot unlock: raw text already expired"),
            Self::Frozen => write!(f, "locked day cannot be read"),
            Self::Json => write!(f, "tidied days cannot be written as JSON"),
            Self::Range(e) => e.fmt(f),
        }
    }
}

/// `main` prints `Debug`; show the readable message instead.
impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for Error {}

impl From<crate::core::error::Error> for Error {
    fn from(e: crate::core::error::Error) -> Self {
        Self::Core(e)
    }
}

impl From<report::Error> for Error {
    fn from(e: report::Error) -> Self {
        Self::Range(e)
    }
}

impl From<retention::Error> for Error {
    fn from(e: retention::Error) -> Self {
        match e {
            retention::Error::Core(e) => Self::Core(e),
            retention::Error::Locked => Self::Locked,
        }
    }
}

impl From<review::Error> for Error {
    fn from(e: review::Error) -> Self {
        match e {
            review::Error::UndoBlocked => Self::UndoBlocked,
            other => Self::Review(other),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn user_text_only_from_topic_or_note() {
        let note = Note {
            seq: 1,
            at: Instant {
                utc: jiff::Timestamp::UNIX_EPOCH,
                offset: jiff::tz::Offset::UTC,
            },
            text: "call with Bo".to_owned(),
            hint: None,
        };
        assert_eq!(UserText::topic("Acme").as_str(), "Acme");
        assert_eq!(UserText::note(&note).as_str(), "call with Bo");
        assert_eq!(UserText::branch_note("ABC-12").as_str(), "ABC-12");
    }
}
