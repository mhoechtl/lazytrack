//! Shared kernel. No feature knowledge.

pub mod config;
pub mod ctx;
pub mod db;
pub mod error;
pub mod hash;
pub mod time;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use error::{Error, Result};

/// Fold a topic name for case-insensitive matching.
///
/// Must match SQLite `lower()`, which backs the unique index on topic names:
/// it folds ASCII only. Unicode folding here would treat `Übung` and `übung`
/// as one topic while the database stores them as two.
#[must_use]
pub fn fold_name(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// Resolve an XDG base directory without reading the environment.
///
/// Callers pass the values of the XDG variable and `HOME`. An empty or relative
/// `xdg` value is ignored, per the XDG spec. With neither usable, returns
/// [`Error::NoHome`].
pub fn xdg_dir(
    xdg: Option<OsString>,
    home: Option<OsString>,
    home_fallback: &str,
) -> Result<PathBuf> {
    if let Some(x) = xdg {
        let p = PathBuf::from(x);
        if p.is_absolute() {
            return Ok(p);
        }
    }
    match home {
        Some(h) if !h.is_empty() => Ok(Path::new(&h).join(home_fallback)),
        _ => Err(Error::NoHome),
    }
}

/// lazytrack's state dir: `$XDG_STATE_HOME/lazytrack`, else `~/.local/state/lazytrack`.
pub fn state_dir() -> Result<PathBuf> {
    Ok(xdg_dir(
        std::env::var_os("XDG_STATE_HOME"),
        std::env::var_os("HOME"),
        ".local/state",
    )?
    .join("lazytrack"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[allow(clippy::unnecessary_wraps)]
    fn os(s: &str) -> Option<OsString> {
        Some(OsString::from(s))
    }

    #[test]
    fn xdg_absolute_wins() {
        let p = xdg_dir(os("/x/data"), os("/home/u"), ".local/share").unwrap();
        assert_eq!(p, PathBuf::from("/x/data"));
    }

    #[test]
    fn xdg_empty_falls_back_to_home() {
        let p = xdg_dir(os(""), os("/home/u"), ".local/share").unwrap();
        assert_eq!(p, PathBuf::from("/home/u/.local/share"));
    }

    #[test]
    fn xdg_relative_falls_back_to_home() {
        let p = xdg_dir(os("rel/dir"), os("/home/u"), ".config").unwrap();
        assert_eq!(p, PathBuf::from("/home/u/.config"));
    }

    #[test]
    fn neither_is_no_home() {
        assert!(matches!(xdg_dir(None, None, ".config"), Err(Error::NoHome)));
    }
}
