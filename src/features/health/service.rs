//! Facts the checks need that are not plain files: the database's own state and the
//! Claude settings text.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::core::error::Result;
use crate::core::time::Day;

/// `PRAGMA journal_mode` of this connection and the highest recorded migration.
pub fn db_facts(conn: &Connection) -> Result<(String, u32)> {
    let journal: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
    let version: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |r| r.get(0),
    )?;
    Ok((journal, u32::try_from(version).unwrap_or(0)))
}

/// File mode of `path`, `None` when it cannot be read.
#[must_use]
pub fn file_mode(path: &Path) -> Option<u32> {
    std::fs::metadata(path).ok().map(|m| m.permissions().mode())
}

/// Text of `<home>/.claude/settings.json`. `None` when `~/.claude` is absent; a missing
/// settings file inside it reads as an empty object (nothing denied).
#[must_use]
pub fn claude_settings(home: &Path) -> Option<String> {
    let dir = home.join(".claude");
    if !dir.is_dir() {
        return None;
    }
    Some(std::fs::read_to_string(dir.join("settings.json")).unwrap_or_else(|_| "{}".to_owned()))
}

/// Marker file (in the state dir) holding the day `lazytrack status --line` last printed.
pub const STATUS_LINE_MARKER: &str = "status-line";
/// Marker file holding the day the daily retention run last finished.
pub const RETENTION_MARKER: &str = "retention-run";

/// `<state dir>/<name>`.
pub fn marker_path(name: &str) -> Result<PathBuf> {
    Ok(crate::core::state_dir()?.join(name))
}

/// Whether `marker` already holds `today`. A missing or unreadable marker reads as no.
#[must_use]
pub fn done_today(marker: &Path, today: Day) -> bool {
    std::fs::read_to_string(marker).is_ok_and(|t| t.trim() == today.0.to_string())
}

/// True on the first call of a tracking day, and records `today` in `marker` (written
/// whole through a temp file and a rename, mode 0600). Later calls that day are false.
pub fn once_per_day(marker: &Path, today: Day) -> std::io::Result<bool> {
    if done_today(marker, today) {
        return Ok(false);
    }
    if let Some(dir) = marker.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let mut tmp = marker.as_os_str().to_owned();
    tmp.push(format!(".{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| writeln!(f, "{}", today.0))
        .and_then(|()| std::fs::rename(&tmp, marker));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.map(|()| true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::core::time::{DEFAULT_DAY_CUTOFF, Instant, day_of};

    fn day_at(utc: &str) -> Day {
        let ts: jiff::Timestamp = utc.parse().unwrap();
        day_of(
            Instant {
                utc: ts,
                offset: jiff::tz::Offset::UTC,
            },
            DEFAULT_DAY_CUTOFF,
        )
    }

    #[test]
    fn once_per_day_true_then_false_then_true_next_tracking_day() {
        let dir = std::env::temp_dir().join(format!("lt-once-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let marker = dir.join("state").join("m");
        // Midnight does not start a new tracking day; the 04:00 cutoff does.
        let late = day_at("2026-03-09T23:00:00Z");
        let after_midnight = day_at("2026-03-10T03:59:00Z");
        let next = day_at("2026-03-10T04:00:00Z");
        assert!(once_per_day(&marker, late).unwrap());
        assert!(!once_per_day(&marker, late).unwrap());
        assert!(!once_per_day(&marker, after_midnight).unwrap());
        assert!(once_per_day(&marker, next).unwrap());
        assert_eq!(
            std::fs::metadata(&marker).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::read_dir(marker.parent().unwrap()).unwrap().count(),
            1
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
