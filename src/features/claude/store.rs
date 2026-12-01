//! `claude_turns`, `claude_sessions`, `claude_ingest` and reads of claude rows in `events`.

use rusqlite::{Connection, OptionalExtension, params};

use super::SOURCE;
use super::model::{Session, StoredTurn, Turn, TurnSource};
use crate::core::error::Result;
use crate::core::time::Instant;

/// One `events` row of the claude source.
pub struct EventRow {
    pub id: i64,
    pub ts_ms: i64,
    pub utc_offset: i32,
    pub data_json: String,
}

fn instant(ms: i64, offset: i32) -> Option<Instant> {
    Some(Instant {
        utc: jiff::Timestamp::from_millisecond(ms).ok()?,
        offset: jiff::tz::Offset::from_seconds(offset).ok()?,
    })
}

fn event_rows(conn: &Connection, sql: &str, arg: &dyn rusqlite::ToSql) -> Result<Vec<EventRow>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(params![SOURCE, arg], |r| {
            Ok(EventRow {
                id: r.get(0)?,
                ts_ms: r.get(1)?,
                utc_offset: r.get(2)?,
                data_json: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Claude events with an id above `last_id`.
pub fn events_after(conn: &Connection, last_id: i64) -> Result<Vec<EventRow>> {
    event_rows(
        conn,
        "SELECT id, ts, utc_offset, data_json FROM events
         WHERE source = ?1 AND id > ?2 ORDER BY id",
        &last_id,
    )
}

/// Every event of one session, oldest first.
pub fn session_events(conn: &Connection, session_id: &str) -> Result<Vec<EventRow>> {
    event_rows(
        conn,
        "SELECT id, ts, utc_offset, data_json FROM events
         WHERE source = ?1
           AND CASE WHEN json_valid(data_json) THEN json_extract(data_json, '$.session_id') END = ?2
         ORDER BY ts, id",
        &session_id,
    )
}

pub fn get_watermark(conn: &Connection) -> Result<i64> {
    Ok(conn
        .query_row(
            "SELECT last_event_id FROM claude_ingest WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

pub fn set_watermark(conn: &Connection, last_id: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO claude_ingest(id, last_event_id) VALUES (1, ?1)
         ON CONFLICT(id) DO UPDATE SET last_event_id = excluded.last_event_id",
        params![last_id],
    )?;
    Ok(())
}

/// Sessions whose last event is at or after `since_ms`.
pub fn sessions_ended_since(conn: &Connection, since_ms: i64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT session_id FROM claude_sessions WHERE ended_at >= ?1")?;
    let ids = stmt
        .query_map(params![since_ms], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids)
}

/// Branch stored for a session, kept when git is unavailable at a later ingest.
pub fn stored_branch(conn: &Connection, session_id: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT branch FROM claude_sessions WHERE session_id = ?1",
            params![session_id],
            |r| r.get(0),
        )
        .optional()?
        .flatten())
}

/// Replace one session's row and all of its turns.
pub fn replace_session(conn: &Connection, s: &Session, turns: &[Turn]) -> Result<()> {
    conn.execute(
        "DELETE FROM claude_turns WHERE session_id = ?1",
        params![s.session_id],
    )?;
    conn.execute(
        "INSERT OR REPLACE INTO claude_sessions
         (session_id, cwd, branch, started_at, ended_at, active_seconds, title)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            s.session_id,
            s.cwd,
            s.branch,
            s.started_at.utc.as_millisecond(),
            s.ended_at.utc.as_millisecond(),
            s.active_seconds,
            s.title
        ],
    )?;
    let mut stmt = conn.prepare(
        "INSERT INTO claude_turns(session_id, cwd, branch, start, end, utc_offset, source)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for t in turns {
        stmt.execute(params![
            s.session_id,
            s.cwd,
            s.branch,
            t.start.utc.as_millisecond(),
            t.end.utc.as_millisecond(),
            t.start.offset.seconds(),
            t.source.as_str()
        ])?;
    }
    Ok(())
}

/// Turns overlapping `[from, to)`, with their session's title.
pub fn turns_between(conn: &Connection, from_ms: i64, to_ms: i64) -> Result<Vec<StoredTurn>> {
    let mut stmt = conn.prepare(
        "SELECT t.session_id, t.cwd, t.branch, s.title, t.start, t.end, t.utc_offset, t.source
         FROM claude_turns t LEFT JOIN claude_sessions s USING (session_id)
         WHERE t.end > ?1 AND t.start < ?2 ORDER BY t.start",
    )?;
    let rows = stmt
        .query_map(params![from_ms, to_ms], |r| {
            let off: i32 = r.get(6)?;
            let src: String = r.get(7)?;
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                instant(r.get(4)?, off),
                instant(r.get(5)?, off),
                TurnSource::parse(&src),
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(session_id, cwd, branch, title, start, end, source)| {
            Some(StoredTurn {
                session_id,
                cwd,
                branch,
                title,
                turn: Turn {
                    start: start?,
                    end: end?,
                    source,
                },
            })
        })
        .collect())
}

pub(super) fn row_instant(row: &EventRow) -> Option<Instant> {
    instant(row.ts_ms, row.utc_offset)
}
