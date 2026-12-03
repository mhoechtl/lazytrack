//! `spool_offsets` and spool event inserts.

use crate::core::hash::event_dedup;
use rusqlite::{Connection, OptionalExtension, params};

use super::model::SpoolLine;
use crate::core::error::Result;

fn to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

fn to_i64(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

/// Stored `(inode, offset)` for a spool file name.
pub fn get_offset(conn: &Connection, file: &str) -> Result<Option<(u64, u64)>> {
    Ok(conn
        .query_row(
            "SELECT inode, offset FROM spool_offsets WHERE file = ?1",
            params![file],
            |r| Ok((to_u64(r.get(0)?), to_u64(r.get(1)?))),
        )
        .optional()?)
}

pub fn set_offset(conn: &Connection, file: &str, inode: u64, offset: u64) -> Result<()> {
    conn.execute(
        "INSERT INTO spool_offsets(file, inode, offset) VALUES (?1, ?2, ?3)
         ON CONFLICT(file) DO UPDATE SET inode = excluded.inode, offset = excluded.offset",
        params![file, to_i64(inode), to_i64(offset)],
    )?;
    Ok(())
}

pub fn rename_offset(conn: &Connection, from: &str, to: &str) -> Result<()> {
    conn.execute("DELETE FROM spool_offsets WHERE file = ?1", params![to])?;
    conn.execute(
        "UPDATE spool_offsets SET file = ?2 WHERE file = ?1",
        params![from, to],
    )?;
    Ok(())
}

pub fn delete_offset(conn: &Connection, file: &str) -> Result<()> {
    conn.execute("DELETE FROM spool_offsets WHERE file = ?1", params![file])?;
    Ok(())
}

/// Insert unless the dedup index already holds it. Returns whether a row was added.
pub fn insert_event(
    conn: &Connection,
    source: &str,
    line: &SpoolLine,
    stream: Option<&str>,
    redact_rule_id: Option<i64>,
) -> Result<bool> {
    let n = conn.execute(
        "INSERT OR IGNORE INTO events(ts, utc_offset, source, kind, stream, data_json, text_state,
           redact_rule_id, dedup)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            line.ts_ms,
            line.utc_offset,
            source,
            line.kind,
            stream,
            line.data_json,
            i64::from(redact_rule_id.is_some()),
            redact_rule_id,
            event_dedup(source, &line.kind, &line.data_json)
        ],
    )?;
    Ok(n > 0)
}
