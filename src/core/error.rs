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
    /// A file we edit in place is not what we expect. A fixed state message, never
    /// the file's text.
    Settings(&'static str),
    /// Neither the XDG variable nor `HOME` is set.
    NoHome,
    /// A database from a dev build before v0.2.0; never migrated, never touched.
    PreRelease(std::path::PathBuf),
    /// A database written by a newer lazytrack.
    NewerSchema(std::path::PathBuf),
    /// `rules edit` left unchanged after an error round. `kept` is the draft file
    /// holding the text; its contents are never printed.
    RulesDiscarded {
        errors: usize,
        kept: std::path::PathBuf,
    },
    /// `rules edit`: the editor failed on a round that showed errors. `kept` is the
    /// draft file holding the text; its contents are never printed.
    RulesEditorFailed {
        kept: std::path::PathBuf,
    },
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
            Self::Settings(m) => write!(f, "{m}"),
            Self::NoHome => write!(
                f,
                "cannot locate home: neither XDG variable nor HOME is set"
            ),
            Self::PreRelease(p) => write!(
                f,
                "{} is a pre-release database; move it aside and run lazytrack again",
                p.display()
            ),
            Self::NewerSchema(p) => write!(
                f,
                "{} was written by a newer lazytrack; upgrade lazytrack",
                p.display()
            ),
            Self::RulesDiscarded { errors, kept } => write!(
                f,
                "edit discarded: {errors} errors not fixed; your text is in {}",
                kept.display()
            ),
            Self::RulesEditorFailed { kept } => write!(
                f,
                "editor failed; nothing changed; your text is in {}",
                kept.display()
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
