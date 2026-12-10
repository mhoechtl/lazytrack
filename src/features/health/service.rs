//! Facts the checks need that are not plain files: the database's own state and the
//! Claude settings text.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use rusqlite::Connection;

use crate::core::error::Result;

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
