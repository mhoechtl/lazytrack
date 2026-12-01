//! Error type for the shared kernel.

use std::fmt;

/// Every failure the kernel can report.
pub enum Error {
    Io(std::io::Error),
    Db(rusqlite::Error),
    Time(jiff::Error),
    /// TOML message only, never file content.
    ConfigParse(String),
    /// Key name only.
    ConfigUnknownKey(String),
    Migration {
        name: String,
        source: rusqlite::Error,
    },
    /// Neither the XDG variable nor `HOME` is set.
    NoHome,
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::Db(e) => write!(f, "database error: {e}"),
            Self::Time(e) => write!(f, "time error: {e}"),
            Self::ConfigParse(m) => write!(f, "config parse error: {m}"),
            Self::ConfigUnknownKey(k) => write!(f, "unknown config key: {k}"),
            Self::Migration { name, source } => {
                write!(f, "migration {name} failed: {source}")
            }
            Self::NoHome => write!(
                f,
                "cannot locate home: neither XDG variable nor HOME is set"
            ),
        }
    }
}

/// `main` returns `Box<dyn Error>`, which prints `Debug`; show the readable message instead.
impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Db(e) | Self::Migration { source: e, .. } => Some(e),
            Self::Time(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Db(e)
    }
}

impl From<jiff::Error> for Error {
    fn from(e: jiff::Error) -> Self {
        Self::Time(e)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn display_unknown_key_names_key() {
        assert_eq!(
            Error::ConfigUnknownKey("foo".into()).to_string(),
            "unknown config key: foo"
        );
    }

    #[test]
    fn display_migration_names_file() {
        let e = Error::Migration {
            name: "001_events".into(),
            source: rusqlite::Error::InvalidQuery,
        };
        assert!(e.to_string().contains("001_events"));
    }
}
