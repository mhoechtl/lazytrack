//! The only code touching `agent_turns`, `agent_sessions`, `agent_session_topics`,
//! `agent_ingest`, and agent rows in `events` (read, and rewritten only by a privacy
//! scrub). An agent's `events.source` is its name.

use rusqlite::{Connection, OptionalExtension, params};

use super::model::{Agent, Session, StoredTurn, Turn, TurnSource};
use crate::core::error::Result;
use crate::core::hash::event_dedup;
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

fn event_rows(
    conn: &Connection,
    agent: Agent,
    sql: &str,
    arg: &dyn rusqlite::ToSql,
) -> Result<Vec<EventRow>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(params![agent.as_str(), arg], |r| {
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
pub fn events_after(conn: &Connection, agent: Agent, last_id: i64) -> Result<Vec<EventRow>> {
    event_rows(
        conn,
        agent,
        "SELECT id, ts, utc_offset, data_json FROM events
         WHERE source = ?1 AND id > ?2 ORDER BY id",
        &last_id,
    )
}

/// Every event of one session, oldest first.
pub fn session_events(conn: &Connection, agent: Agent, session_id: &str) -> Result<Vec<EventRow>> {
    event_rows(
        conn,
        agent,
        "SELECT id, ts, utc_offset, data_json FROM events
         WHERE source = ?1
           AND stream = ?2
         ORDER BY ts, id",
        &session_id,
    )
}

/// Claude events not yet redacted, for a scrub.
pub fn unredacted_events(conn: &Connection, agent: Agent) -> Result<Vec<EventRow>> {
    event_rows(
        conn,
        agent,
        "SELECT id, ts, utc_offset, data_json FROM events
         WHERE source = ?1 AND text_state = ?2 ORDER BY id",
        &0,
    )
}

/// Replace one event's data with its redacted form. When an identical redacted row
/// already exists (the dedup index), this row is deleted instead: both said the same.
pub fn rewrite_redacted(conn: &Connection, agent: Agent, id: i64, data_json: &str) -> Result<()> {
    let kind: Option<String> = conn
        .query_row("SELECT kind FROM events WHERE id = ?1", [id], |r| r.get(0))
        .optional()?;
    let Some(kind) = kind else { return Ok(()) };
    // A hash of a short title can be confirmed by guessing: rehash the redacted form.
    let r = conn.execute(
        "UPDATE events SET data_json = ?2, text_state = 1, dedup = ?3 WHERE id = ?1",
        params![id, data_json, event_dedup(agent.as_str(), &kind, data_json)],
    );
    match r {
        Ok(_) => Ok(()),
        Err(rusqlite::Error::SqliteFailure(e, _))
            if e.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            conn.execute("DELETE FROM events WHERE id = ?1", params![id])?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

/// Every session id seen in claude events.
pub fn all_session_ids(conn: &Connection, agent: Agent) -> Result<Vec<String>> {
    let mut stmt = conn
        .prepare("SELECT DISTINCT stream FROM events WHERE source = ?1 AND stream IS NOT NULL")?;
    let ids = stmt
        .query_map(params![agent.as_str()], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids)
}

/// Remote stored for a session, kept when git is unavailable at a later ingest.
pub fn stored_remote(conn: &Connection, agent: Agent, session_id: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT git_remote FROM agent_sessions WHERE agent = ?2 AND session_id = ?1",
            params![session_id, agent.as_str()],
            |r| r.get(0),
        )
        .optional()?
        .flatten())
}

/// The topic picked by hand for a session.
pub fn manual_topic(conn: &Connection, agent: Agent, session_id: &str) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT topic_id FROM agent_session_topics WHERE agent = ?2 AND session_id = ?1",
            params![session_id, agent.as_str()],
            |r| r.get(0),
        )
        .optional()?)
}

/// Record a manual pick and show it on the session at once.
pub fn set_manual_topic(
    conn: &Connection,
    agent: Agent,
    session_id: &str,
    topic_id: i64,
    now_ms: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO agent_session_topics(agent, session_id, topic_id, created_at_ts)
         VALUES (?4, ?1, ?2, ?3)
         ON CONFLICT(agent, session_id) DO UPDATE SET topic_id = excluded.topic_id",
        params![session_id, topic_id, now_ms, agent.as_str()],
    )?;
    conn.execute(
        "UPDATE agent_sessions SET topic_id = ?2, rule_id = NULL WHERE agent = ?3 AND session_id = ?1",
        params![session_id, topic_id, agent.as_str()],
    )?;
    Ok(())
}

/// `(cwd, git_remote, private)` of a session.
pub fn place(
    conn: &Connection,
    agent: Agent,
    session_id: &str,
) -> Result<Option<(String, Option<String>, bool)>> {
    Ok(conn
        .query_row(
            "SELECT COALESCE(cwd, ''), git_remote, redact_rule_id IS NOT NULL FROM agent_sessions
             WHERE agent = ?2 AND session_id = ?1",
            params![session_id, agent.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?)
}

pub fn get_watermark(conn: &Connection, agent: Agent) -> Result<i64> {
    Ok(conn
        .query_row(
            "SELECT last_event_id FROM agent_ingest WHERE agent = ?1",
            [agent.as_str()],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

pub fn set_watermark(conn: &Connection, agent: Agent, last_id: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO agent_ingest(agent, last_event_id) VALUES (?2, ?1)
         ON CONFLICT(agent) DO UPDATE SET last_event_id = excluded.last_event_id",
        params![last_id, agent.as_str()],
    )?;
    Ok(())
}

/// Sessions whose last event is at or after `since_ms`.
pub fn sessions_ended_since(conn: &Connection, agent: Agent, since_ms: i64) -> Result<Vec<String>> {
    let mut stmt = conn
        .prepare("SELECT session_id FROM agent_sessions WHERE agent = ?2 AND ended_at_ts >= ?1")?;
    let ids = stmt
        .query_map(params![since_ms, agent.as_str()], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids)
}

/// Branch stored for a session, kept when git is unavailable at a later ingest.
pub fn stored_branch(conn: &Connection, agent: Agent, session_id: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT branch FROM agent_sessions WHERE agent = ?2 AND session_id = ?1",
            params![session_id, agent.as_str()],
            |r| r.get(0),
        )
        .optional()?
        .flatten())
}

/// The rule that assigned a session's topic at its last rebuild.
pub fn stored_rule(conn: &Connection, agent: Agent, session_id: &str) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT rule_id FROM agent_sessions WHERE agent = ?2 AND session_id = ?1",
            params![session_id, agent.as_str()],
            |r| r.get(0),
        )
        .optional()?
        .flatten())
}

/// Replace one session's row and all of its turns.
pub fn replace_session(conn: &Connection, s: &Session, turns: &[Turn]) -> Result<()> {
    let agent = s.agent;
    conn.execute(
        "DELETE FROM agent_turns WHERE agent = ?2 AND session_id = ?1",
        params![s.session_id, agent.as_str()],
    )?;
    conn.execute(
        "INSERT OR REPLACE INTO agent_sessions
         (agent, session_id, cwd, branch, started_at_ts, ended_at_ts, active_ms, title,
          git_remote, topic_id, rule_id, redact_rule_id)
         VALUES (?12, ?1, ?2, ?3, ?4, ?5, ?6 * 1000, ?7, ?8, ?9, ?10, ?11)",
        params![
            s.session_id,
            (!s.cwd.is_empty()).then_some(&s.cwd),
            s.branch,
            s.started_at.utc.as_millisecond(),
            s.ended_at.utc.as_millisecond(),
            s.active_seconds,
            s.title,
            s.git_remote,
            s.topic_id,
            s.rule_id,
            s.redact_rule_id,
            s.agent.as_str()
        ],
    )?;
    let mut stmt = conn.prepare(
        "INSERT INTO agent_turns(agent, session_id, start_ts, end_ts, utc_offset, source)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for t in turns {
        stmt.execute(params![
            agent.as_str(),
            s.session_id,
            t.start.utc.as_millisecond(),
            t.end.utc.as_millisecond(),
            t.start.offset.seconds(),
            t.source.as_str()
        ])?;
    }
    Ok(())
}

/// Turns overlapping `[from, to)`, with their session's title.
pub fn turns_between(
    conn: &Connection,
    agent: Agent,
    from_ms: i64,
    to_ms: i64,
) -> Result<Vec<StoredTurn>> {
    let mut stmt = conn.prepare(
        "SELECT t.session_id, COALESCE(s.cwd, ''), s.branch, s.title, t.start_ts, t.end_ts,
                t.utc_offset, t.source, s.topic_id, s.rule_id, s.redact_rule_id IS NOT NULL
         FROM agent_turns t LEFT JOIN agent_sessions s USING (agent, session_id)
         WHERE t.agent = ?3 AND t.end_ts > ?1 AND t.start_ts < ?2 ORDER BY t.start_ts",
    )?;
    let rows = stmt
        .query_map(params![from_ms, to_ms, agent.as_str()], |r| {
            let off: i32 = r.get(6)?;
            let src: String = r.get(7)?;
            let tags = (
                r.get::<_, Option<i64>>(8)?,
                r.get::<_, Option<i64>>(9)?,
                r.get::<_, Option<bool>>(10)?.unwrap_or(false),
            );
            Ok((
                tags,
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
        .filter_map(
            |((topic_id, rule_id, private), session_id, cwd, branch, title, start, end, source)| {
                Some(StoredTurn {
                    agent,
                    session_id,
                    cwd,
                    branch,
                    title,
                    topic_id,
                    rule_id,
                    private,
                    turn: Turn {
                        start: start?,
                        end: end?,
                        source,
                    },
                })
            },
        )
        .collect())
}

/// The `Instant` of one event row; `None` when out of range.
#[must_use]
pub fn row_instant(row: &EventRow) -> Option<Instant> {
    instant(row.ts_ms, row.utc_offset)
}
