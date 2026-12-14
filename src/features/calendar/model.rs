//! Calendar types. Nothing here formats the feed URL or an event title.

use std::fmt;

use crate::core::time::Day;

/// Where a feed comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Url,
    File,
}

impl SourceKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Url => "url",
            Self::File => "file",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "url" => Some(Self::Url),
            "file" => Some(Self::File),
            _ => None,
        }
    }
}

/// A feed URL or path. Feeds often carry a token in the path, so it has no `Display`
/// and its `Debug` is redacted; read it only through [`SecretUrl::expose`].
#[derive(Clone, PartialEq, Eq)]
pub struct SecretUrl(String);

impl SecretUrl {
    #[must_use]
    pub fn new(url: String) -> Self {
        Self(url)
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretUrl(<redacted>)")
    }
}

/// One `calendar_sources` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub id: i64,
    pub kind: SourceKind,
    pub url: SecretUrl,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub last_attempt_ms: Option<i64>,
    pub last_ok_ms: Option<i64>,
    pub last_status: Option<String>,
    /// Raw text: the address guessed as the feed owner's.
    pub owner_email: Option<String>,
}

/// Fetch bookkeeping written after each sync attempt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FetchState {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub last_attempt_ms: Option<i64>,
    pub last_ok_ms: Option<i64>,
    pub last_status: Option<String>,
}

/// An occurrence to store. `day` is its tracking day, computed at sync.
#[derive(Clone, PartialEq, Eq)]
pub struct NewEvent {
    pub uid: String,
    pub recurrence_ms: Option<i64>,
    pub start_ms: i64,
    pub end_ms: i64,
    pub title: Option<String>,
    pub tentative: bool,
    pub day: Day,
}

/// A stored occurrence, ready for attribution. Its `Debug` omits the title.
#[derive(Clone, PartialEq, Eq)]
pub struct Meeting {
    pub start: jiff::Timestamp,
    pub end: jiff::Timestamp,
    pub title: Option<String>,
    pub tentative: bool,
    pub event_id: i64,
}

impl fmt::Debug for Meeting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Meeting")
            .field("start", &self.start)
            .field("end", &self.end)
            .field("tentative", &self.tentative)
            .field("event_id", &self.event_id)
            .finish_non_exhaustive()
    }
}

/// What one sync of one source did. Stored as `last_status` via [`SyncStatus::code`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncStatus {
    /// New content read (a 200, or a file source read).
    Fetched,
    /// The server answered 304; the cache was used.
    NotModified,
    /// The fetch failed and there was no cache; stored events are unchanged.
    Offline,
    /// The fetch failed; events were rebuilt from the cache of an earlier fetch.
    Cached,
    /// The content is not usable iCalendar; stored events are unchanged.
    ParseError,
    /// The cache dir or file could not be used safely; stored events are unchanged.
    CacheError,
}

impl SyncStatus {
    /// Short fixed code for `calendar_sources.last_status`.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::Fetched => "fetched",
            Self::NotModified => "not_modified",
            Self::Offline => "offline",
            Self::Cached => "cached",
            Self::ParseError => "parse_error",
            Self::CacheError => "cache_error",
        }
    }

    /// The fetch reached the source (its content is current).
    #[must_use]
    pub fn reached(self) -> bool {
        matches!(self, Self::Fetched | Self::NotModified)
    }
}

/// Result of syncing one source: counts and a status, no text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncOutcome {
    pub source_id: i64,
    /// Events stored for the replaced days.
    pub events: usize,
    pub status: SyncStatus,
}

/// What `calendar add` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Added {
    pub outcome: SyncOutcome,
    /// `user:pass@` was removed from the address before storing it.
    pub userinfo_stripped: bool,
}

/// A source as `calendar list` shows it. `url` is already redacted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceView {
    pub id: i64,
    pub kind: SourceKind,
    pub url: String,
    pub last_ok_ms: Option<i64>,
    pub last_status: Option<String>,
    pub events: usize,
}

/// Every failure the calendar feature can report. Variants carry ids, never text.
pub enum Error {
    Core(crate::core::error::Error),
    /// The address given to `calendar add` was refused.
    Url(super::logic::UrlError),
    /// The database is in memory, so there is no data dir for the feed cache.
    NoDataDir,
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(e) => e.fmt(f),
            Self::Url(e) => e.fmt(f),
            Self::NoDataDir => f.write_str("calendar cache needs a database file"),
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
            Self::Url(e) => Some(e),
            Self::NoDataDir => None,
        }
    }
}

impl From<crate::core::error::Error> for Error {
    fn from(e: crate::core::error::Error) -> Self {
        Self::Core(e)
    }
}

impl From<super::logic::UrlError> for Error {
    fn from(e: super::logic::UrlError) -> Self {
        Self::Url(e)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Core(e.into())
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
