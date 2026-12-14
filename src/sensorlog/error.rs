//! Errors of the sensor log. `Display` never contains input text: a line or a
//! `redact.toml` can hold a window title, and errors end up in stderr and journald.

use std::fmt;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// Another process holds `writer.lock` for this sensor.
    AlreadyRunning,
    /// JSON that did not parse: serde's category and position only, never its message
    /// (which can quote the offending value).
    Json {
        category: &'static str,
        line: usize,
        column: usize,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "sensor log I/O: {}", e.kind()),
            Error::AlreadyRunning => write!(f, "another writer holds the sensor lock"),
            Error::Json {
                category,
                line,
                column,
            } => write!(f, "invalid JSON ({category}) at {line}:{column}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        let category = match e.classify() {
            serde_json::error::Category::Io => "io",
            serde_json::error::Category::Syntax => "syntax",
            serde_json::error::Category::Data => "data",
            serde_json::error::Category::Eof => "eof",
        };
        Error::Json {
            category,
            line: e.line(),
            column: e.column(),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn json_error_display_has_no_input() {
        let e = serde_json::from_str::<serde_json::Value>(r#"{"title":"secret"#).unwrap_err();
        let shown = Error::from(e).to_string();
        assert!(!shown.contains("secret"), "{shown}");
        let e = serde_json::from_str::<u32>(r#""secret""#).unwrap_err();
        let shown = Error::from(e).to_string();
        assert!(!shown.contains("secret"), "{shown}");
    }
}
