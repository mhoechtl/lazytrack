//! Retention types.

use std::fmt;

/// Every failure the retention feature can report.
pub enum Error {
    Core(crate::core::error::Error),
    /// The day already has a lock row.
    Locked,
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(e) => e.fmt(f),
            Self::Locked => write!(f, "day is already locked"),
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
            Self::Locked => None,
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
